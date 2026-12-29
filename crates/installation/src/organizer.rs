//! An objective can span projects and agents. Only a verified account sees its
//! groups. A membership never conveys access or keeps a deleted conversation alive.
use crate::{
    config::id,
    error::{Error, Result},
    service::Service,
    store::Db,
};
use cairn_contracts::{
    ConversationGroup, ConversationId, OrganizationAction, OrganizeChatsInput, OrganizeChatsOutput,
};
use rusqlite::params;
use std::collections::HashSet;

pub(crate) const SCHEMA: &str = include_str!("organizer.sql");
const MAX_GROUPS: usize = 100;
const MAX_MEMBERSHIPS: usize = 4000;

fn visible_group(db: &Db<'_>, account: &str, group: &str) -> Result<()> {
    if !db
        .0
        .prepare_cached("SELECT 1 FROM conversation_groups WHERE account_id=? AND id=?")?
        .exists(params![account, group])?
    {
        return Err(Error::not_found("Conversation group not found."));
    }
    Ok(())
}

pub(crate) fn members(db: &Db<'_>, account: &str, group: &str) -> Result<HashSet<String>> {
    visible_group(db, account, group)?;
    Ok(db.0.prepare_cached(
        "SELECT chat_id FROM conversation_group_members m JOIN conversations c ON c.id=m.chat_id
         WHERE account_id=? AND group_id=? AND c.lifecycle='active'",
    )?.query_map(params![account, group], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn list(db: &Db<'_>, account: &str) -> Result<OrganizeChatsOutput> {
    let groups = db.0.prepare_cached(
        "SELECT id,name FROM conversation_groups WHERE account_id=? ORDER BY name COLLATE NOCASE,id",
    )?.query_map([account], |row| Ok(ConversationGroup {
        id: row.get(0)?,
        name: row.get(1)?,
        chat_ids: vec![],
    }))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut groups = groups;
    let mut statement = db.0.prepare_cached(
        "SELECT chat_id FROM conversation_group_members m JOIN conversations c ON c.id=m.chat_id
         WHERE account_id=? AND group_id=? AND c.lifecycle='active' ORDER BY chat_id",
    )?;
    for group in &mut groups {
        group.chat_ids = statement
            .query_map(params![account, group.id], |row| {
                Ok(ConversationId(row.get(0)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(OrganizeChatsOutput { groups })
}

fn checked_name(name: &str) -> Result<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(Error::bad(
            "Give the group a single-line name of 1 to 80 characters.",
        ));
    }
    Ok(trimmed)
}

fn change(db: &Db<'_>, account: &str, action: &OrganizationAction) -> Result<OrganizeChatsOutput> {
    match action {
        OrganizationAction::List => {}
        OrganizationAction::Create { name } => {
            db.0.prepare_cached(
                "INSERT INTO conversation_groups(account_id,id,name) VALUES(?,?,?)",
            )?
            .execute(params![account, id(), checked_name(name)?])?;
        }
        OrganizationAction::Rename { group_id, name } => {
            visible_group(db, account, group_id)?;
            db.0.prepare_cached(
                "UPDATE conversation_groups SET name=? WHERE account_id=? AND id=?",
            )?
            .execute(params![checked_name(name)?, account, group_id])?;
        }
        OrganizationAction::Delete { group_id } => {
            visible_group(db, account, group_id)?;
            db.0.prepare_cached("DELETE FROM conversation_groups WHERE account_id=? AND id=?")?
                .execute(params![account, group_id])?;
        }
        OrganizationAction::Add { group_id, chat_ids }
        | OrganizationAction::Remove { group_id, chat_ids } => {
            visible_group(db, account, group_id)?;
            if !(1..=200).contains(&chat_ids.len()) {
                return Err(Error::bad("Select between 1 and 200 conversations."));
            }
            let mut active = db
                .0
                .prepare_cached("SELECT 1 FROM conversations WHERE id=? AND lifecycle='active'")?;
            let mut update = db.0.prepare_cached(if matches!(action, OrganizationAction::Add { .. }) {
                "INSERT INTO conversation_group_members(account_id,group_id,chat_id) VALUES(?,?,?) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM conversation_group_members WHERE account_id=? AND group_id=? AND chat_id=?"
            })?;
            for chat in chat_ids {
                if !active.exists([&chat.0])? {
                    return Err(Error::not_found("Conversation not found."));
                }
                update.execute(params![account, group_id, chat.0])?;
            }
        }
    }

    // Bound the complete response, including the management tools. Returning
    // an error here rolls back the entire batch in the writer transaction.
    let output = list(db, account)?;
    if output.groups.len() > MAX_GROUPS {
        return Err(Error::bad("Keep up to 100 conversation groups."));
    }
    if output
        .groups
        .iter()
        .map(|g| g.chat_ids.len())
        .sum::<usize>()
        > MAX_MEMBERSHIPS
    {
        return Err(Error::bad("Keep up to 4000 group memberships."));
    }
    Ok(output)
}

pub(crate) async fn organize(
    s: &Service,
    account: String,
    input: OrganizeChatsInput,
) -> Result<OrganizeChatsOutput> {
    if matches!(input.action, OrganizationAction::List) {
        return s.store.read_snapshot(move |db| list(db, &account)).await;
    }
    s.store
        .transaction(move |db| change(db, &account, &input.action))
        .await
}
