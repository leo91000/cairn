//! How background work and people share the slots of each node (ADR-0103).
use super::*;
use crate::common::{ChatRunFixture, StoreAgentFixture};
use cairn_installation::{
    config::MAIN_AGENT_ID, native::policy::CALLER, nodes::exclusive_state::Reservation,
};

const ELEVEN_MINUTES: i64 = 11 * 60_000;

struct Fleet {
    owner: Owner,
    titan: String,
    desk: String,
}

impl Fleet {
    /// Titan is the first priority of the agent, before Desk.
    async fn new(titan_slots: u64) -> Self {
        let owner = Owner::new().await;
        let (titan, desk) = (id(), id());
        for (node, name, slots) in [(&titan, "Titan", titan_slots), (&desk, "Desk", 8)] {
            let mut record = schedulable_node(node, &limits(16, 65536, 8_388_608));
            record["name"] = name.into();
            record["slots"] = slots.into();
            // Only the slots bind.
            record["capabilities"]["diskMiB"] = 8_388_608.into();
            record["capabilities"]["diskTotalMiB"] = 8_388_608.into();
            owner.put_node_fixture(record).await;
        }
        let mut agent = owner.service.agent_snapshot(MAIN_AGENT_ID).await.unwrap();
        agent["access"]["nodes"] = json!([titan, desk]);
        agent["nodePriorities"] = json!([titan, desk]);
        owner.service.store.put_agent_fixture(agent).await.unwrap();
        Self { owner, titan, desk }
    }

    async fn background(&self) -> Value {
        self.owner
            .service
            .chat_run_fixture(MAIN_AGENT_ID, None, "Delegated work")
            .await
            .unwrap()
            .1
    }

    async fn person(&self) -> Value {
        CALLER.scope(Some(id()), self.background()).await
    }

    /// Requires `run` to stay on `node`, as an existing environment does.
    async fn on(&self, mut run: Value, node: &str) -> Value {
        self.owner
            .service
            .store
            .change_run_fixture(text(&run, "chatId"), json!({ "pinnedNodeId": node }))
            .await
            .unwrap();
        run["pinnedNodeId"] = node.into();
        run
    }

    async fn waiting_since(&self, run: &Value, queued_at: i64) {
        self.owner
            .service
            .store
            .update_run_boundary_fixture(text(run, "chatId"), json!({ "queuedAt": queued_at }))
            .await
            .unwrap();
    }

    async fn reserve(&self, run: &Value) -> Result<(String, String), String> {
        let attempt = id();
        let checked = placement::check(&self.owner.service, run).await;
        let reserved = placement::reserve(&self.owner.service, run, &attempt).await;
        assert_eq!(
            checked.is_ok(),
            reserved.is_ok(),
            "{checked:?} {reserved:?}"
        );
        reserved
            .map(|placement| (attempt, text(&placement, "nodeId").to_owned()))
            .map_err(|error| {
                assert!(placement::is_no_capacity(&error), "{}", error.message);
                error.message
            })
    }

    async fn release(&self, attempt: &str) {
        placement::release(&self.owner.service, attempt)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn background_work_leaves_the_last_slot_of_a_large_node_to_people() {
    let fleet = Fleet::new(8).await;
    let titan = fleet.titan.clone();
    let mut held = Vec::new();
    for _ in 0..7 {
        let run = fleet.on(fleet.background().await, &titan).await;
        held.push(fleet.reserve(&run).await.unwrap().0);
    }
    let next = fleet.on(fleet.background().await, &titan).await;
    let refused = fleet.reserve(&next).await.unwrap_err();
    assert!(
        refused.contains("Titan keeps 1 free slot for messages from people"),
        "{refused}"
    );

    let resumed = fleet.on(fleet.person().await, &titan).await;
    let (message, node) = fleet.reserve(&resumed).await.unwrap();
    assert_eq!(node, titan);
    let another = fleet.on(fleet.person().await, &titan).await;
    let full = fleet.reserve(&another).await.unwrap_err();
    assert!(full.contains("Titan has 0 free slots"), "{full}");

    // The slot that background work frees goes back to people first.
    fleet.release(&held.pop().unwrap()).await;
    assert!(fleet.reserve(&next).await.is_err());
    fleet.reserve(&another).await.unwrap();
    fleet.release(&message).await;
    assert!(fleet.reserve(&next).await.is_err());
    fleet.release(&held.pop().unwrap()).await;
    fleet.reserve(&next).await.unwrap();
}

#[tokio::test]
async fn small_nodes_keep_every_slot_for_all_work() {
    let fleet = Fleet::new(3).await;
    for _ in 0..3 {
        let run = fleet.on(fleet.background().await, &fleet.titan).await;
        fleet.reserve(&run).await.unwrap();
    }
}

#[tokio::test]
async fn new_work_overflows_to_the_free_node_and_leaves_the_reserve_to_environments() {
    let fleet = Fleet::new(4).await;
    for _ in 0..3 {
        assert_eq!(
            fleet.reserve(&fleet.background().await).await.unwrap().1,
            fleet.titan
        );
    }
    assert_eq!(
        fleet.reserve(&fleet.background().await).await.unwrap().1,
        fleet.desk
    );
    assert_eq!(
        fleet.reserve(&fleet.person().await).await.unwrap().1,
        fleet.desk
    );
    // An environment that exists on Titan, or the person's own choice, can use it.
    let mut chosen = fleet.person().await;
    fleet
        .owner
        .service
        .store
        .change_run_fixture(
            text(&chosen, "chatId"),
            json!({ "preferredNodeId": fleet.titan }),
        )
        .await
        .unwrap();
    chosen["preferredNodeId"] = fleet.titan.clone().into();
    let (attempt, node) = fleet.reserve(&chosen).await.unwrap();
    assert_eq!(node, fleet.titan);
    fleet.release(&attempt).await;
    let resumed = fleet.on(fleet.person().await, &fleet.titan).await;
    assert_eq!(fleet.reserve(&resumed).await.unwrap().1, fleet.titan);
}

#[tokio::test]
async fn overdue_background_work_gets_a_bounded_share_while_people_keep_writing() {
    let fleet = Fleet::new(8).await;
    let titan = fleet.titan.clone();
    let mut people = Vec::new();
    for _ in 0..7 {
        let run = fleet.on(fleet.person().await, &titan).await;
        people.push(fleet.reserve(&run).await.unwrap().0);
    }
    let mut overdue = Vec::new();
    for _ in 0..3 {
        let run = fleet.on(fleet.background().await, &titan).await;
        assert!(fleet.reserve(&run).await.is_err());
        fleet.waiting_since(&run, now() - ELEVEN_MINUTES).await;
        overdue.push(run);
    }
    fleet.reserve(&overdue[0]).await.unwrap();
    fleet.release(&people.pop().unwrap()).await;
    fleet.reserve(&overdue[1]).await.unwrap();
    // Two of eight slots is its share: the next free slot stays with people.
    fleet.release(&people.pop().unwrap()).await;
    assert!(fleet.reserve(&overdue[2]).await.is_err());
    let person = fleet.on(fleet.person().await, &titan).await;
    fleet.reserve(&person).await.unwrap();
}

#[tokio::test]
async fn overdue_background_work_prefers_a_free_node_to_the_reserve() {
    let fleet = Fleet::new(4).await;
    for _ in 0..3 {
        let run = fleet.on(fleet.person().await, &fleet.titan).await;
        fleet.reserve(&run).await.unwrap();
    }
    let run = fleet.background().await;
    fleet.waiting_since(&run, now() - ELEVEN_MINUTES).await;
    assert_eq!(fleet.reserve(&run).await.unwrap().1, fleet.desk);
    // Each node remembers the class of the turn that took its last slot.
    let store = &fleet.owner.service.store;
    for (node, person) in [(&fleet.titan, true), (&fleet.desk, false)] {
        let start = store.kv(&format!("node-last-start:{node}")).await.unwrap();
        assert_eq!(start.unwrap()["person"], person);
    }
}

#[tokio::test]
async fn an_exclusive_reservation_still_closes_the_node_to_people() {
    let fleet = Fleet::new(8).await;
    let mut reservation: Reservation = serde_json::from_value(json!({
        "id": id(),
        "nodeId": fleet.titan,
        "ownerChatId": id(),
        "ownerAttemptId": id(),
        "memberAttemptIds": [],
        "messageId": null,
        "reason": "Benchmark",
        "input": { "reason": "Benchmark", "durationSeconds": 60 },
        "createdAt": now(),
        "order": 1,
        "waitUntil": now() + 60_000,
        "state": "acquired",
        "expiresAt": now() + 60_000,
        "error": null,
    }))
    .unwrap();
    let save = async |reservation: &Reservation| {
        let reservation = reservation.clone();
        fleet
            .owner
            .service
            .store
            .write(move |db| db.save_exclusive_reservation(&reservation))
            .await
            .unwrap();
    };
    save(&reservation).await;
    let resumed = fleet.on(fleet.person().await, &fleet.titan).await;
    assert!(fleet.reserve(&resumed).await.is_err());
    reservation.state = cairn_contracts::ExclusiveState::Released;
    save(&reservation).await;
    fleet.reserve(&resumed).await.unwrap();
}
