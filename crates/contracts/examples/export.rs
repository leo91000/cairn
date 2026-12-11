use cairn_contracts::{beacon::*, *};
use std::{fs, path::Path};
use ts_rs::TS;

fn export<T: TS + 'static>(root: &Path, _contract: Contract) {
    let config = ts_rs::Config::default().with_out_dir(root.join("typescript"));
    T::export_all(&config).unwrap();
}

fn main() {
    let root = std::env::args().nth(1).expect("output directory");
    let root = Path::new(&root);
    fs::create_dir_all(root).unwrap();
    export::<ListRunArtifactsInput>(root, Contract::Deserialize);
    export::<ListRunArtifactsOutput>(root, Contract::Deserialize);
    export::<ReadRunArtifactInput>(root, Contract::Deserialize);
    export::<ReadRunArtifactOutput>(root, Contract::Deserialize);
    export::<SetRunArtifactVisibilityInput>(root, Contract::Deserialize);
    export::<Deliverable>(root, Contract::Deserialize);
    export::<ReadSkillInput>(root, Contract::Deserialize);
    export::<SkillInput>(root, Contract::Deserialize);
    export::<ListSkillsInput>(root, Contract::Deserialize);
    export::<Skill>(root, Contract::Deserialize);
    export::<SkillSource>(root, Contract::Deserialize);
    export::<SkillFile>(root, Contract::Deserialize);
    export::<SkillLimits>(root, Contract::Deserialize);
    export::<SkillBundle>(root, Contract::Deserialize);
    export::<SkillFileContent>(root, Contract::Deserialize);
    export::<SkillUpload>(root, Contract::Deserialize);
    export::<SkillImport>(root, Contract::Deserialize);
    export::<SkillArchiveChunk>(root, Contract::Deserialize);
    export::<SkillDiffLine>(root, Contract::Deserialize);
    export::<SkillSourceChange>(root, Contract::Deserialize);
    export::<SkillSourceVersion>(root, Contract::Deserialize);
    export::<SkillSourceStatus>(root, Contract::Deserialize);
    export::<SkillChange>(root, Contract::Deserialize);
    export::<EditSkillFilesInput>(root, Contract::Deserialize);
    export::<SaveSkillInput>(root, Contract::Deserialize);
    export::<ReadSkillFileInput>(root, Contract::Deserialize);
    export::<ExportSkillArchiveInput>(root, Contract::Deserialize);
    export::<StageSkillUploadInput>(root, Contract::Deserialize);
    export::<UpdateSkillSourceInput>(root, Contract::Deserialize);
    export::<DeleteSkillOutput>(root, Contract::Deserialize);
    export::<ForgetSkillSourceOutput>(root, Contract::Deserialize);
    export::<SkillMetadata>(root, Contract::Deserialize);
    export::<ImportSkillInput>(root, Contract::Deserialize);
    export::<ImportProjectInput>(root, Contract::Deserialize);
    export::<ListSourceProjectsInput>(root, Contract::Deserialize);
    export::<PluginProject>(root, Contract::Deserialize);
    export::<PluginProjectPage>(root, Contract::Deserialize);
    let skill_clients = serde_json::json!([
        {
            "name": "listSkills",
            "input": "ListSkillsInput",
            "output": "Skill",
            "method": "GET",
            "path": "/skills",
            "query": [
                "scope"
            ],
            "optionalQuery": [
                "scope"
            ],
            "array": true
        },
        {
            "name": "readSkillBundle",
            "input": "SkillInput",
            "output": "SkillBundle",
            "method": "GET",
            "path": "/skills/{scope}/{name}/bundle"
        },
        {
            "name": "readSkillFile",
            "input": "ReadSkillFileInput",
            "output": "SkillFileContent",
            "method": "GET",
            "path": "/skills/{scope}/{name}/file",
            "query": [
                "path"
            ]
        },
        {
            "name": "editSkillFiles",
            "input": "EditSkillFilesInput",
            "output": "SkillBundle",
            "method": "POST",
            "path": "/skills/{scope}/{name}/bundle"
        },
        {
            "name": "saveSkill",
            "input": "SaveSkillInput",
            "output": "SkillMetadata",
            "method": "PUT",
            "path": "/skills/{scope}/{name}"
        },
        {
            "name": "importSkill",
            "deferred": true,
            "input": "ImportSkillInput",
            "output": "SkillImport",
            "method": "POST",
            "path": "/skills/import"
        },
        {
            "name": "deleteSkill",
            "input": "SkillInput",
            "output": "DeleteSkillOutput",
            "method": "DELETE",
            "path": "/skills/{scope}/{name}"
        },
        {
            "name": "exportSkillArchive",
            "input": "ExportSkillArchiveInput",
            "output": "SkillArchiveChunk",
            "method": "GET",
            "path": "/skills/{scope}/{name}/archive",
            "query": [
                "offset",
                "revision"
            ],
            "optionalQuery": [
                "revision"
            ]
        },
        {
            "name": "getSkillSourceStatus",
            "deferred": true,
            "input": "SkillInput",
            "output": "SkillSourceStatus",
            "method": "GET",
            "path": "/skills/{scope}/{name}/source"
        },
        {
            "name": "updateSkillSource",
            "deferred": true,
            "input": "UpdateSkillSourceInput",
            "output": "SkillBundle",
            "method": "POST",
            "path": "/skills/{scope}/{name}/source/update"
        },
        {
            "name": "forgetSkillSource",
            "input": "SkillInput",
            "output": "ForgetSkillSourceOutput",
            "method": "DELETE",
            "path": "/skills/{scope}/{name}/source"
        },
        {
            "name": "stageSkillUpload",
            "input": "StageSkillUploadInput",
            "output": "SkillUpload",
            "method": "POST",
            "path": "/skills/stage"
        },
        {
            "name": "importProject",
            "deferred": true,
            "input": "ImportProjectInput",
            "output": "Project",
            "method": "POST",
            "path": "/projects/import"
        },
        {
            "name": "listSourceProjects",
            "deferred": true,
            "input": "ListSourceProjectsInput",
            "output": "PluginProjectPage",
            "method": "GET",
            "path": "/plugins/{pluginId}/projects",
            "query": [
                "source",
                "instance",
                "page",
                "query"
            ]
        }
    ]);
    fs::write(
        root.join("skill-clients.json"),
        serde_json::to_string_pretty(&skill_clients).unwrap() + "\n",
    )
    .unwrap();
    export::<CodingAgentAccount>(root, Contract::Deserialize);
    export::<CodingAgentAccounts>(root, Contract::Deserialize);
    export::<AccountUsage>(root, Contract::Deserialize);
    export::<AccountWindow>(root, Contract::Deserialize);
    export::<AntigravityQuota>(root, Contract::Deserialize);
    export::<AntigravityQuotaWindow>(root, Contract::Deserialize);
    export::<AccountResets>(root, Contract::Deserialize);
    export::<AccountSignIn>(root, Contract::Deserialize);
    export::<ListAccountsInput>(root, Contract::Deserialize);
    export::<AccountInput>(root, Contract::Deserialize);
    export::<AccountSettings>(root, Contract::Deserialize);
    export::<ReplaceAccountInput>(root, Contract::Deserialize);
    export::<OrderAccountsInput>(root, Contract::Deserialize);
    export::<ConnectAccountInput>(root, Contract::Deserialize);
    export::<ReplaceAccountKeyInput>(root, Contract::Deserialize);
    export::<AccountCodeInput>(root, Contract::Deserialize);
    export::<AccountMutationOutput>(root, Contract::Deserialize);
    export::<ApiKeyProvider>(root, Contract::Deserialize);
    export::<AccountProviderInput>(root, Contract::Deserialize);
    export::<ConnectAccountOutput>(root, Contract::Deserialize);
    export::<ModelCatalog>(root, Contract::Deserialize);
    export::<CodingAgentModel>(root, Contract::Deserialize);
    export::<ModelRoute>(root, Contract::Deserialize);
    export::<ServiceTier>(root, Contract::Deserialize);
    export::<ReasoningOption>(root, Contract::Deserialize);
    export::<ListModelsInput>(root, Contract::Deserialize);
    export::<AccountProvidersOutput>(root, Contract::Deserialize);
    export::<AccountSignInProgressOutput>(root, Contract::Deserialize);
    export::<AccountSignInProgress>(root, Contract::Deserialize);
    export::<OrderAccountsOutput>(root, Contract::Deserialize);
    export::<RefreshAccountsOutput>(root, Contract::Deserialize);
    let account_clients = serde_json::json!([
        {"name":"listModels","input":"ListModelsInput","output":"ModelCatalog","method":"GET","path":"/{provider}/models","query":["availabilityOnly"],"optionalQuery":["availabilityOnly"]},
        {"name":"listModelAvailability","input":"ListModelsInput","output":"ModelCatalog","method":"GET","path":"/{provider}/model-availability"},
        {"name":"listCodingAgentAccountProviders","input":"AccountProviderInput","output":"AccountProvidersOutput","method":"GET","path":"/accounts/providers/{provider}"},
        {"name":"getCodingAgentAccountSignIn","input":"ListAccountsInput","output":"AccountSignInProgressOutput","method":"GET","path":"/accounts/sign-in"},
        {"name":"listCodingAgentAccounts","input":"ListAccountsInput","output":"CodingAgentAccounts","method":"GET","path":"/accounts"},
        {"name":"refreshCodingAgentAccounts","input":"ListAccountsInput","output":"RefreshAccountsOutput","method":"POST","path":"/accounts/refresh"},
        {"name":"connectCodingAgentAccount","input":"ConnectAccountInput","output":"ConnectAccountOutput","method":"POST","path":"/accounts"},
        {"name":"reconnectCodingAgentAccount","input":"AccountInput","output":"ConnectAccountOutput","method":"POST","path":"/accounts/{accountId}/sign-in"},
        {"name":"replaceCodingAgentAccountKey","input":"ReplaceAccountKeyInput","output":"ConnectAccountOutput","method":"POST","path":"/accounts/{accountId}/api-key"},
        {"name":"replaceCodingAgentAccount","input":"ReplaceAccountInput","output":"CodingAgentAccount","method":"PUT","path":"/accounts/{accountId}"},
        {"name":"orderCodingAgentAccounts","input":"OrderAccountsInput","output":"OrderAccountsOutput","method":"POST","path":"/accounts/order"},
        {"name":"deleteCodingAgentAccount","input":"AccountInput","output":"AccountMutationOutput","method":"DELETE","path":"/accounts/{accountId}"},
        {"name":"submitCodingAgentAccountCode","input":"AccountCodeInput","output":"AccountMutationOutput","method":"POST","path":"/accounts/sign-in/code"},
        {"name":"cancelCodingAgentAccountSignIn","input":"ListAccountsInput","output":"AccountMutationOutput","method":"DELETE","path":"/accounts/sign-in"}
    ]);
    fs::write(
        root.join("account-clients.json"),
        serde_json::to_string_pretty(&account_clients).unwrap() + "\n",
    )
    .unwrap();

    export::<DelegationProject>(root, Contract::Deserialize);
    export::<DelegationWorkspace>(root, Contract::Deserialize);
    export::<DelegateTaskInput>(root, Contract::Deserialize);
    export::<TaskCancelInput>(root, Contract::Deserialize);
    export::<TaskStatusInput>(root, Contract::Deserialize);
    export::<DelegatedTask>(root, Contract::Deserialize);
    export::<TaskStatusOutput>(root, Contract::Deserialize);

    export::<WithdrawQuestionInput>(root, Contract::Deserialize);
    export::<AskQuestionsOutput>(root, Contract::Deserialize);
    export::<PendingQuestion>(root, Contract::Deserialize);
    export::<PendingQuestionsOutput>(root, Contract::Deserialize);

    export::<ChatQuestion>(root, Contract::Deserialize);
    export::<QuestionField>(root, Contract::Deserialize);
    export::<QuestionOption>(root, Contract::Deserialize);
    export::<QuestionAnswer>(root, Contract::Deserialize);
    export::<QuestionAnswerInput>(root, Contract::Deserialize);
    export::<AskQuestionsInput>(root, Contract::Deserialize);
    export::<ChatQuestionInput>(root, Contract::Deserialize);
    export::<AnswerChatQuestionInput>(root, Contract::Deserialize);
    export::<ListChatQuestionsOutput>(root, Contract::Deserialize);
    export::<ChatSideQuestion>(root, Contract::Deserialize);
    export::<SideQuestionInput>(root, Contract::Deserialize);
    export::<AskChatSideQuestionInput>(root, Contract::Deserialize);
    export::<ChatSideQuestionInput>(root, Contract::Deserialize);
    export::<ListChatSideQuestionsOutput>(root, Contract::Deserialize);
    export::<WaitForOutput>(root, Contract::Deserialize);
    export::<ChatWakeup>(root, Contract::Deserialize);
    export::<WaitExternalCondition>(root, Contract::Deserialize);
    export::<WaitResult>(root, Contract::Deserialize);
    export::<WaitCondition>(root, Contract::Deserialize);
    export::<TimeCondition>(root, Contract::Deserialize);
    export::<WaitObservation>(root, Contract::Deserialize);
    export::<WaitObservationMember>(root, Contract::Deserialize);
    export::<WaitDisplay>(root, Contract::Deserialize);
    export::<WaitResultDisplay>(root, Contract::Deserialize);
    export::<WaitMemberProgress>(root, Contract::Deserialize);
    export::<PluginWaitData>(root, Contract::Deserialize);

    export::<ChatShare>(root, Contract::Deserialize);
    export::<SetChatShareInput>(root, Contract::Deserialize);
    export::<ConversationRetention>(root, Contract::Deserialize);
    export::<SetConversationRetentionInput>(root, Contract::Deserialize);
    export::<GetConversationRetentionInput>(root, Contract::Deserialize);
    export::<ChatExecution>(root, Contract::Deserialize);
    export::<CodingAgentOptions>(root, Contract::Deserialize);
    export::<SwitchChatCodingAgentInput>(root, Contract::Deserialize);
    export::<EditChatMessageInput>(root, Contract::Deserialize);
    export::<ChatMessageReference>(root, Contract::Deserialize);
    export::<ListChatsInput>(root, Contract::Deserialize);
    export::<GetChatInput>(root, Contract::Deserialize);
    export::<ReadChatContentInput>(root, Contract::Deserialize);
    export::<ChatContentOutput>(root, Contract::Deserialize);
    export::<GetChatOutput>(root, Contract::Deserialize);
    export::<ListChatsOutput>(root, Contract::Deserialize);
    export::<DeleteChatMessageOutput>(root, Contract::Deserialize);
    export::<ConversationId>(root, Contract::Deserialize);
    export::<CreateChatInput>(root, Contract::Deserialize);
    export::<ChatInput>(root, Contract::Deserialize);
    export::<PlanApproval>(root, Contract::Deserialize);
    export::<ResumeChatInput>(root, Contract::Deserialize);
    export::<ResumeChatWaitInput>(root, Contract::Deserialize);
    export::<ChatMessageInput>(root, Contract::Deserialize);
    export::<SendChatMessageInput>(root, Contract::Deserialize);
    export::<RenameChatInput>(root, Contract::Deserialize);
    export::<SetChatPausedInput>(root, Contract::Deserialize);
    export::<ConfirmChatInput>(root, Contract::Deserialize);
    export::<UploadChatAttachmentInput>(root, Contract::Deserialize);
    export::<ChatAttachment>(root, Contract::Deserialize);
    export::<ChatMessage>(root, Contract::Deserialize);
    export::<Chat>(root, Contract::Deserialize);
    export::<ChatCompaction>(root, Contract::Deserialize);
    export::<ChatRequester>(root, Contract::Deserialize);
    export::<ConversationRequester>(root, Contract::Deserialize);
    export::<CodingAgentSwitch>(root, Contract::Deserialize);
    export::<ContextUsage>(root, Contract::Deserialize);
    export::<ExecutionNode>(root, Contract::Deserialize);
    export::<NodeConfiguration>(root, Contract::Deserialize);
    export::<NodeCapabilities>(root, Contract::Deserialize);
    export::<NodeResources>(root, Contract::Deserialize);
    export::<ExecutionResources>(root, Contract::Serialize);
    export::<NativeModeRequest>(root, Contract::Deserialize);
    export::<NativeModeObserved>(root, Contract::Deserialize);
    export::<NativeModeProposal>(root, Contract::Deserialize);
    export::<NodeStoragePolicy>(root, Contract::Deserialize);
    export::<NodeDiskAccounting>(root, Contract::Deserialize);
    export::<NodeAgent>(root, Contract::Deserialize);
    export::<NodeUsage>(root, Contract::Deserialize);
    export::<StaleDisks>(root, Contract::Deserialize);
    export::<NativeCaller>(root, Contract::Deserialize);
    export::<NativeModePreview>(root, Contract::Deserialize);
    export::<NativeModeChange>(root, Contract::Deserialize);
    export::<ChangeNativeNodeModeInput>(root, Contract::Deserialize);
    export::<NativeModeChangeOutput>(root, Contract::Deserialize);
    export::<CreateNodeEnrollmentInput>(root, Contract::Deserialize);
    export::<UpdateNodeInput>(root, Contract::Deserialize);
    export::<UpdateNodeStorageInput>(root, Contract::Deserialize);
    export::<RevokeNodeInput>(root, Contract::Deserialize);
    export::<NodeRevocation>(root, Contract::Deserialize);
    export::<NodeEnrollment>(root, Contract::Deserialize);
    export::<ListNodesInput>(root, Contract::Deserialize);
    export::<NodeInput>(root, Contract::Deserialize);
    let chat_clients = serde_json::json!(
        [
        {"name":"getChatShare","input":"ChatInput","output":"ChatShare","method":"GET","path":"/chats/{chatId}/share"},
        {"name":"setChatShare","input":"SetChatShareInput","output":"ChatShare","method":"PUT","path":"/chats/{chatId}/share"},
        {"name":"revokeChatShare","input":"ChatInput","output":"ChatShare","method":"DELETE","path":"/chats/{chatId}/share"},
        {"name":"answerChatQuestion","input":"AnswerChatQuestionInput","output":"ChatQuestion","method":"POST","path":"/chats/{chatId}/questions/{questionId}/answer","bodyField":"answer"},
        {"name":"cancelChatQuestion","input":"ChatQuestionInput","output":"ChatQuestion","method":"POST","path":"/chats/{chatId}/questions/{questionId}/cancel"},
        {"name":"askChatSideQuestion","input":"AskChatSideQuestionInput","output":"ChatSideQuestion","method":"POST","path":"/chats/{chatId}/side-questions","bodyField":"question"},
        {"name":"cancelChatSideQuestion","input":"ChatSideQuestionInput","output":"ChatSideQuestion","method":"POST","path":"/chats/{chatId}/side-questions/{sideQuestionId}/cancel"},

            {
                "name": "getConversationRetention",
                "input": "GetConversationRetentionInput",
                "output": "ConversationRetention",
                "method": "GET",
                "path": "/settings/conversations"
            },
            {
                "name": "setConversationRetention",
                "input": "SetConversationRetentionInput",
                "output": "ConversationRetention",
                "method": "PUT",
                "path": "/settings/conversations"
            },
            {
                "name": "createChat",
                "input": "CreateChatInput",
                "output": "Chat",
                "method": "POST",
                "path": "/chats"
            },
            {
                "name": "getChat",
                "input": "ChatInput",
                "output": "Chat",
                "method": "GET",
                "path": "/chats/{chatId}"
            },
            {
                "name": "sendChatMessage",
                "bodyField": "message",
                "input": "SendChatMessageInput",
                "output": "ChatMessage",
                "method": "POST",
                "path": "/chats/{chatId}/messages"
            },
            {
                "name": "editChatMessage",
                "bodyField": "message",
                "input": "EditChatMessageInput",
                "output": "ChatMessage",
                "method": "PUT",
                "path": "/chats/{chatId}/messages/{messageId}"
            },
            {
                "name": "deleteChatMessage",
                "input": "ChatMessageReference",
                "output": "DeleteChatMessageOutput",
                "method": "DELETE",
                "path": "/chats/{chatId}/messages/{messageId}"
            },
            {
                "name": "renameChat",
                "input": "RenameChatInput",
                "output": "Chat",
                "method": "PUT",
                "path": "/chats/{chatId}"
            },
            {
                "name": "setChatPaused",
                "input": "SetChatPausedInput",
                "output": "Chat",
                "method": "POST",
                "path": "/chats/{chatId}/pause"
            },
            {
                "name": "stopChat",
                "input": "ChatInput",
                "output": "Chat",
                "method": "POST",
                "path": "/chats/{chatId}/stop"
            },
            {
                "name": "compactChat",
                "input": "ChatInput",
                "output": "Chat",
                "method": "POST",
                "path": "/chats/{chatId}/compact"
            },
            {
                "name": "resumeChat",
                "input": "ResumeChatInput",
                "output": "Run",
                "method": "POST",
                "path": "/chats/{chatId}/resume"
            },
            {
                "name": "resumeChatWait",
                "input": "ResumeChatWaitInput",
                "output": "Chat",
                "method": "POST",
                "path": "/chats/{chatId}/wait/resume"
            },
            {
                "name": "deleteChat",
                "input": "ConfirmChatInput",
                "output": "Chat",
                "method": "DELETE",
                "path": "/chats/{chatId}"
            }
        ]
    );
    fs::write(
        root.join("chat-clients.json"),
        serde_json::to_string_pretty(&chat_clients).unwrap() + "\n",
    )
    .unwrap();

    export::<GetPlacementInput>(root, Contract::Deserialize);
    export::<ConfigurePlacementInput>(root, Contract::Deserialize);
    export::<ConversationPlacement>(root, Contract::Serialize);
    export::<MoveToNodeInput>(root, Contract::Deserialize);
    export::<MoveToNodeOutput>(root, Contract::Serialize);
    export::<NodeMoveStarted>(root, Contract::Serialize);
    export::<NodeMoveOperationInput>(root, Contract::Deserialize);
    export::<NodeMoveOperation>(root, Contract::Serialize);
    export::<ReleaseExclusiveInput>(root, Contract::Deserialize);
    export::<AcquireExclusiveInput>(root, Contract::Deserialize);
    export::<ExclusiveReservation>(root, Contract::Serialize);
    export::<ExclusiveStatusOutput>(root, Contract::Serialize);
    let node_clients = serde_json::json!([
        {"name":"getConversationPlacement", "input":"GetPlacementInput", "output":"ConversationPlacement", "method":"GET", "path":"/nodes/placement/{runId}"},
        {"name":"configureConversationPlacement", "input":"ConfigurePlacementInput", "output":"ConversationPlacement", "method":"PUT", "path":"/nodes/placement/{runId}"},
        {"name":"moveConversationToNode", "input":"MoveToNodeInput", "output":"MoveToNodeOutput", "method":"POST", "path":"/nodes/placement/{runId}/move"},
        {"name":"releaseNodeReservation", "input":"ReleaseExclusiveInput", "output":"ExclusiveReservation", "method":"POST", "path":"/nodes/reservations/exclusive/{reservationId}/release"},

        {"name":"createNodeEnrollment", "input":"CreateNodeEnrollmentInput", "output":"NodeEnrollment", "method":"POST", "path":"/nodes/enrollments"},
        {"name":"updateNodeStorage", "input":"UpdateNodeStorageInput", "output":"ExecutionNode", "method":"PUT", "path":"/nodes/{nodeId}/storage"},
        {"name":"revokeNode", "input":"RevokeNodeInput", "output":"NodeRevocation", "method":"POST", "path":"/nodes/{nodeId}/revoke"}
    ]);
    fs::write(
        root.join("node-clients.json"),
        serde_json::to_string_pretty(&node_clients).unwrap() + "\n",
    )
    .unwrap();
    let run_clients = serde_json::json!([
        {
            "name": "readRunHistory", "input": "ReadRunHistoryInput", "output": "HistoryPage",
            "method": "GET", "path": "/runs/{runId}/history", "query": ["before", "history"],
        },
        {
            "name": "cancelRun", "input": "RunInput", "output": "CancelRunOutput",
            "method": "POST", "path": "/runs/{runId}/cancel",
        },
        {
            "name": "cleanupRun", "input": "RunInput", "output": "CleanupRunOutput",
            "method": "POST", "path": "/runs/{runId}/cleanup",
        },
    ]);
    fs::write(
        root.join("run-clients.json"),
        serde_json::to_string_pretty(&run_clients).unwrap() + "\n",
    )
    .unwrap();
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/run-contracts.json")).unwrap();
    let states: Vec<RunState> = serde_json::from_value(corpus["states"].clone()).unwrap();
    let retries: Vec<Retry> = serde_json::from_value(corpus["retries"].clone()).unwrap();
    let lists: Vec<ListRunsInput> = serde_json::from_value(corpus["lists"].clone()).unwrap();
    fs::write(
        root.join("run-wire.json"),
        serde_json::to_string_pretty(
            &serde_json::json!({"states": states, "retries": retries, "lists": lists}),
        )
        .unwrap()
            + "\n",
    )
    .unwrap();
    export::<ListRunsInput>(root, Contract::Deserialize);
    export::<GetRunInput>(root, Contract::Deserialize);
    export::<ReadRunContentInput>(root, Contract::Deserialize);
    export::<RunContentOutput>(root, Contract::Serialize);
    export::<RunEvent>(root, Contract::Deserialize);
    export::<RunHistoryWindowOutput>(root, Contract::Serialize);
    export::<ReadRunHistoryInput>(root, Contract::Deserialize);
    export::<HistoryPage>(root, Contract::Deserialize);
    export::<TimelineEntry>(root, Contract::Serialize);
    export::<LargeTimelineReference>(root, Contract::Serialize);
    export::<ReadLargeTimelineInput>(root, Contract::Deserialize);
    export::<TimelineChange>(root, Contract::Serialize);
    export::<ReadRunTimelineInput>(root, Contract::Deserialize);
    export::<RunTimelineOutput>(root, Contract::Serialize);
    export::<RunHistoryOutput>(root, Contract::Serialize);
    export::<Run>(root, Contract::Serialize);
    export::<RunState>(root, Contract::Serialize);
    export::<Retry>(root, Contract::Serialize);
    export::<RunInput>(root, Contract::Deserialize);
    export::<CancelRunOutput>(root, Contract::Serialize);
    export::<CleanupRunOutput>(root, Contract::Serialize);
    export::<ResumeExecutionSelection>(root, Contract::Deserialize);
    export::<ResumeRunInput>(root, Contract::Deserialize);
    export::<ResumeRunOutput>(root, Contract::Serialize);
    export::<QualificationFixture>(root, Contract::Serialize);
    export::<CreateProjectInput>(root, Contract::Deserialize);
    export::<ReplaceProjectInput>(root, Contract::Deserialize);
    export::<ProjectInput>(root, Contract::Deserialize);
    export::<ListProjectsInput>(root, Contract::Deserialize);
    export::<ListProjectsOutput>(root, Contract::Serialize);
    export::<Project>(root, Contract::Serialize);
    export::<DeleteProjectOutput>(root, Contract::Serialize);
    export::<CreateAgentInput>(root, Contract::Deserialize);
    export::<AgentPluginGrants>(root, Contract::Serialize);
    export::<ReplaceAgentPluginGrantsInput>(root, Contract::Deserialize);
    export::<ReplaceAgentInput>(root, Contract::Deserialize);
    export::<SetAgentAvatarInput>(root, Contract::Deserialize);
    export::<AgentInput>(root, Contract::Deserialize);
    export::<ListAgentsInput>(root, Contract::Deserialize);
    export::<ListAgentsOutput>(root, Contract::Serialize);
    export::<Agent>(root, Contract::Serialize);
    export::<DeleteAgentOutput>(root, Contract::Serialize);
    export::<AvatarConfiguration>(root, Contract::Serialize);
    export::<AgentPreview>(root, Contract::Serialize);
    export::<MergeAgentsInput>(root, Contract::Deserialize);
    export::<MergeAgentsOutput>(root, Contract::Serialize);
    export::<AgentAccountInput>(root, Contract::Deserialize);
    export::<ListAgentAccountsOutput>(root, Contract::Serialize);
    export::<UsableAgentsOutput>(root, Contract::Serialize);
    export::<HookRule>(root, Contract::Serialize);
    export::<HookRuleSummary>(root, Contract::Serialize);
    export::<HookRuleVersion>(root, Contract::Serialize);
    export::<HookRuleCatalog>(root, Contract::Serialize);
    export::<ListHookRulesInput>(root, Contract::Deserialize);
    export::<ListHookRulesOutput>(root, Contract::Serialize);
    export::<HookRuleInput>(root, Contract::Deserialize);
    export::<CreateHookRuleInput>(root, Contract::Deserialize);
    export::<ReplaceHookRuleInput>(root, Contract::Deserialize);
    export::<SetHookRuleEnabledInput>(root, Contract::Deserialize);
    export::<SetHookRuleEmergencyPauseInput>(root, Contract::Deserialize);
    export::<DuplicateHookRuleInput>(root, Contract::Deserialize);
    export::<DeleteHookRuleOutput>(root, Contract::Serialize);
    export::<ListHookRuleVersionsOutput>(root, Contract::Serialize);
    export::<ValidateHookRuleInput>(root, Contract::Deserialize);
    export::<ValidateHookRuleOutput>(root, Contract::Serialize);
    export::<GetHookRuleCatalogInput>(root, Contract::Deserialize);
    export::<HookRuleTriggering>(root, Contract::Serialize);
    export::<ListHookRuleTriggeringsInput>(root, Contract::Deserialize);
    export::<ListHookRuleTriggeringsOutput>(root, Contract::Serialize);
    export::<HookRuleTriggeringInput>(root, Contract::Deserialize);
    export::<ListHookRuleTemplatesInput>(root, Contract::Deserialize);
    export::<ListHookRuleTemplatesOutput>(root, Contract::Serialize);
    export::<InstallHookRuleTemplateInput>(root, Contract::Deserialize);
    export::<InstallHookRuleTemplateOutput>(root, Contract::Serialize);
    export::<SchedulePreviewInput>(root, Contract::Deserialize);
    export::<SchedulePreviewOutput>(root, Contract::Serialize);
    export::<RunTaskSnapshot>(root, Contract::Serialize);
    fs::write(root.join("rule-clients.json"), serde_json::to_string_pretty(&serde_json::json!([
        { "name": "listHookRules", "input": "ListHookRulesInput", "output": "ListHookRulesOutput", "method": "GET", "path": "/hook-rules", "query": ["agentId", "instanceId"], "optionalQuery": ["agentId", "instanceId"] },
        { "name": "getHookRuleCatalog", "input": "GetHookRuleCatalogInput", "output": "HookRuleCatalog", "method": "GET", "path": "/hook-rules/catalog", "query": ["agentId"], "optionalQuery": ["agentId"] },
        { "name": "validateHookRule", "input": "ValidateHookRuleInput", "output": "ValidateHookRuleOutput", "method": "POST", "path": "/hook-rules/validate" },
        { "name": "previewSchedule", "input": "SchedulePreviewInput", "output": "SchedulePreviewOutput", "method": "POST", "path": "/hook-rules/schedule/preview" },
        { "name": "listHookRuleTemplates", "input": "ListHookRuleTemplatesInput", "output": "ListHookRuleTemplatesOutput", "method": "GET", "path": "/hook-rules/templates", "query": ["instanceId"], "optionalQuery": ["instanceId"] },
        { "name": "installHookRuleTemplate", "input": "InstallHookRuleTemplateInput", "output": "InstallHookRuleTemplateOutput", "method": "POST", "path": "/hook-rules/templates/install" },
        { "name": "getHookRule", "input": "HookRuleInput", "output": "HookRule", "method": "GET", "path": "/hook-rules/{ruleId}" },
        { "name": "listHookRuleVersions", "input": "HookRuleInput", "output": "ListHookRuleVersionsOutput", "method": "GET", "path": "/hook-rules/{ruleId}/versions" },
        { "name": "listHookRuleTriggerings", "input": "ListHookRuleTriggeringsInput", "output": "ListHookRuleTriggeringsOutput", "method": "GET", "path": "/hook-rules/{ruleId}/triggerings", "query": ["cursor"], "optionalQuery": ["cursor"] },
        { "name": "getHookRuleTriggering", "input": "HookRuleTriggeringInput", "output": "HookRuleTriggering", "method": "GET", "path": "/hook-rule-triggerings/{triggeringId}" },
        { "name": "createHookRule", "input": "CreateHookRuleInput", "output": "HookRule", "method": "POST", "path": "/hook-rules" },
        { "name": "replaceHookRule", "input": "ReplaceHookRuleInput", "output": "HookRule", "method": "PUT", "path": "/hook-rules/{ruleId}" },
        { "name": "setHookRuleEnabled", "input": "SetHookRuleEnabledInput", "output": "HookRule", "method": "POST", "path": "/hook-rules/{ruleId}/enabled" },
        { "name": "setHookRuleEmergencyPause", "input": "SetHookRuleEmergencyPauseInput", "output": "HookRule", "method": "POST", "path": "/hook-rules/{ruleId}/emergency-pause" },
        { "name": "liftHookRuleBudget", "input": "HookRuleInput", "output": "HookRule", "method": "POST", "path": "/hook-rules/{ruleId}/budget" },
        { "name": "runHookRule", "input": "HookRuleInput", "output": "HookRuleTriggering", "method": "POST", "path": "/hook-rules/{ruleId}/run" },
        { "name": "duplicateHookRule", "input": "DuplicateHookRuleInput", "output": "HookRule", "method": "POST", "path": "/hook-rules/{ruleId}/duplicate" },
        { "name": "deleteHookRule", "input": "HookRuleInput", "output": "DeleteHookRuleOutput", "method": "DELETE", "path": "/hook-rules/{ruleId}" }
    ])).unwrap() + "\n").unwrap();
    export::<McpInput>(root, Contract::Deserialize);
    export::<McpIdInput>(root, Contract::Deserialize);
    export::<TestMcpInput>(root, Contract::Deserialize);
    export::<TestMcpAtRevisionInput>(root, Contract::Deserialize);
    export::<UpdateMcpInput>(root, Contract::Deserialize);
    export::<ListMcpsInput>(root, Contract::Deserialize);
    export::<BeginMcpInput>(root, Contract::Deserialize);
    export::<ProbeMcpInput>(root, Contract::Deserialize);
    export::<McpView>(root, Contract::Serialize);
    export::<ListMcpsOutput>(root, Contract::Serialize);
    export::<McpMutationOutput>(root, Contract::Serialize);
    export::<BeginMcpOutput>(root, Contract::Serialize);
    export::<McpConnectionStatus>(root, Contract::Serialize);
    export::<ProbeMcpOutput>(root, Contract::Serialize);
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/mcp-contracts.json")).unwrap();
    let creates: Vec<McpInput> = corpus["creates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| serde_json::from_value(v.clone()).unwrap())
        .collect();
    let replacements: Vec<UpdateMcpInput> = creates
        .iter()
        .map(|input| {
            serde_json::from_value(serde_json::json!({
                "id": "00000000-0000-4000-8000-000000000001",
                "revision": 1,
                "connection": input,
            }))
            .unwrap()
        })
        .collect();
    fs::write(
        root.join("mcp-wire.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "creates": creates,
            "replacements": replacements,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
    let clients = serde_json::json!([
        {
            "name": "listMcps",
            "input": "ListMcpsInput",
            "output": "ListMcpsOutput",
            "method": "GET",
            "path": "/mcps"
        },
        {
            "name": "createMcp",
            "input": "McpInput",
            "output": "McpView",
            "method": "POST",
            "path": "/mcps"
        },
        {
            "name": "updateMcp",
            "input": "UpdateMcpInput",
            "output": "McpView",
            "method": "PUT",
            "path": "/mcps/{id}"
        },
        {
            "name": "deleteMcp",
            "input": "McpIdInput",
            "output": "McpMutationOutput",
            "method": "DELETE",
            "path": "/mcps/{id}"
        },
        {
            "name": "probeMcp",
            "input": "ProbeMcpInput",
            "output": "ProbeMcpOutput",
            "method": "POST",
            "path": "/mcps/probe"
        },
        {
            "name": "testMcpAtRevision",
            "input": "TestMcpAtRevisionInput",
            "output": "McpView",
            "method": "POST",
            "path": "/mcps/{id}/test-at-revision"
        },
        {
            "name": "disconnectMcp",
            "input": "McpIdInput",
            "output": "McpMutationOutput",
            "method": "POST",
            "path": "/mcps/{id}/disconnect"
        },
        {
            "name": "beginMcpConnection",
            "input": "BeginMcpInput",
            "output": "BeginMcpOutput",
            "method": "POST",
            "path": "/mcps/{id}/connect"
        },
        {
            "name": "mcpConnectionStatus",
            "input": "McpIdInput",
            "output": "McpConnectionStatus",
            "method": "POST",
            "path": "/mcps/{id}/callback"
        },
        {
            "name": "cancelMcpConnection",
            "input": "McpIdInput",
            "output": "McpMutationOutput",
            "method": "POST",
            "path": "/mcps/{id}/cancel"
        }
    ]);
    fs::write(
        root.join("mcp-clients.json"),
        serde_json::to_string_pretty(&clients).unwrap() + "\n",
    )
    .unwrap();
    export::<ListPluginPackagesInput>(root, Contract::Deserialize);
    export::<DeletePluginPackageOutput>(root, Contract::Serialize);
    export::<PluginManifest>(root, Contract::Serialize);
    export::<PluginSetup>(root, Contract::Serialize);
    export::<PackageVersion>(root, Contract::Serialize);
    export::<PluginEntry>(root, Contract::Serialize);
    export::<PluginCatalog>(root, Contract::Serialize);
    export::<ProgramRelease>(root, Contract::Serialize);
    export::<InstalledProgram>(root, Contract::Serialize);
    export::<ProgramState>(root, Contract::Serialize);
    export::<ListPluginResourcesInput>(root, Contract::Deserialize);
    export::<ListPluginResourcesOutput>(root, Contract::Serialize);
    export::<ResolvePluginResourceInput>(root, Contract::Deserialize);
    export::<ResolvePluginResourceOutput>(root, Contract::Serialize);
    export::<ListPluginProgramsInput>(root, Contract::Deserialize);
    export::<ListPluginProgramsOutput>(root, Contract::Serialize);
    export::<InstallPluginPackageInput>(root, Contract::Deserialize);
    export::<ApprovePluginPackageInput>(root, Contract::Deserialize);
    export::<ActivatePluginPackageInput>(root, Contract::Deserialize);
    export::<PluginPackageInput>(root, Contract::Deserialize);
    export::<PluginOperationInput>(root, Contract::Deserialize);
    export::<PluginProgramInput>(root, Contract::Deserialize);
    export::<PluginOperationResult>(root, Contract::Serialize);
    export::<PluginOperation>(root, Contract::Serialize);
    export::<PluginOperationStarted>(root, Contract::Serialize);
    export::<PluginConnection>(root, Contract::Serialize);
    export::<PluginConfiguration>(root, Contract::Deserialize);
    export::<PluginFormInput>(root, Contract::Deserialize);
    export::<PluginActionInput>(root, Contract::Deserialize);
    export::<PluginEnabledInput>(root, Contract::Deserialize);
    export::<PluginInstanceInput>(root, Contract::Deserialize);
    export::<ManagePluginInput>(root, Contract::Deserialize);
    export::<ListPluginInstancesOutput>(root, Contract::Serialize);
    export::<ManagePluginOutput>(root, Contract::Serialize);
    export::<PluginFormResult>(root, Contract::Serialize);
    let plugin_corpus: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/plugin-contracts.json"
    ))
    .unwrap();
    let plugin_inputs: Vec<ManagePluginInput> = plugin_corpus["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| serde_json::from_value(value.clone()).unwrap())
        .collect();
    let plugin_instance = PluginConnection {
        id: "00000000-0000-4000-8000-000000000013".into(),
        plugin_id: "fixture".into(),
        name: "Test instance".into(),
        max_messages_per_hour: 20,
        max_per_person_per_hour: 5,
        enabled: true,
        revision: "revision".into(),
        settings: serde_json::from_value(
            serde_json::json!({ "nested": { "ids": [1,null,false] } }),
        )
        .unwrap(),
        ..Default::default()
    };
    let plugin_outputs = vec![
        ManagePluginOutput::Setup {
            manifest: Box::new(PluginManifest::parse("json",r#"{"id":"fixture","name":"Fixture","version":"1.0.0","apiVersion":2,"capabilities":[]}"#).unwrap()),
            setup: PluginSetup::default(),
            callback_url: None,
            management_url: None,
        },
        ManagePluginOutput::Saved {
            instance: plugin_instance.clone(),
        },
        ManagePluginOutput::Enabled {
            instance: plugin_instance.clone(),
        },
        ManagePluginOutput::People {
            instance: plugin_instance,
        },
        ManagePluginOutput::Form {
            form: PluginFormResult {
                values: serde_json::from_value(serde_json::json!({ "nested": [1,null,true] }))
                    .unwrap(),
                ..Default::default()
            },
        },
        ManagePluginOutput::Tested {
            ok: true,
            message: "Ready".into(),
        },
        ManagePluginOutput::View {
            view: serde_json::json!([{ "type": "text", "text": "Ready" }]),
        },
        ManagePluginOutput::Action {
            result: serde_json::json!({ "notice": "Updated", "view": [] }),
        },
        ManagePluginOutput::Signin {
            flow: PluginSigninFlow {
                state: "pending".into(),
                ..Default::default()
            },
        },
        ManagePluginOutput::SigninCancelled { cancelled: true },
        ManagePluginOutput::Disconnected {
            disconnected: true,
            revoked: None,
            message: "Disconnected".into(),
        },
        ManagePluginOutput::Deleted { deleted: true },
    ];
    fs::write(
        root.join("plugin-wire.json"),
        serde_json::to_string_pretty(
            &serde_json::json!({ "inputs": plugin_inputs, "outputs": plugin_outputs }),
        )
        .unwrap()
            + "\n",
    )
    .unwrap();
    fs::write(root.join("plugin-clients.json"), serde_json::to_string_pretty(&serde_json::json!([
        {"name": "listPluginPackages", "input": "ListPluginPackagesInput", "output": "PluginCatalog", "method": "GET", "path": "/plugins"},
        {"name": "installPluginPackage", "input": "InstallPluginPackageInput", "output": "PackageVersion", "method": "POST", "path": "/plugins/packages"},
        {"deferred": true, "name": "approvePluginPackage", "input": "ApprovePluginPackageInput", "output": "PackageVersion", "method": "POST", "path": "/plugins/packages/{pluginId}/approve"},
        {"deferred": true, "name": "activatePluginPackage", "input": "ActivatePluginPackageInput", "output": "PackageVersion", "method": "POST", "path": "/plugins/packages/{pluginId}/activate"},
        {"name": "getPluginResourceOperation", "input": "PluginOperationInput", "output": "PluginOperation", "method": "GET", "path": "/plugins/resources/operations/{operationId}"},
        {"name": "listPluginResources", "input": "ListPluginResourcesInput", "output": "ListPluginResourcesOutput", "method": "GET", "deferred": true, "path": "/plugins/{pluginId}/connections/{instanceId}/resources", "query": ["resourceType", "page", "query", "agentId"], "optionalQuery": ["agentId"]},
        {"name": "resolvePluginResource", "input": "ResolvePluginResourceInput", "output": "ResolvePluginResourceOutput", "method": "GET", "deferred": true, "path": "/plugins/{pluginId}/connections/{instanceId}/resources/ancestors", "query": ["resourceType", "id", "agentId"], "optionalQuery": ["agentId"]},
        {"name": "listPluginPrograms", "input": "ListPluginProgramsInput", "output": "ListPluginProgramsOutput", "method": "GET", "path": "/plugins/{pluginId}/programs"},
        {"name": "getPluginOperation", "input": "PluginOperationInput", "output": "PluginOperation", "method": "GET", "path": "/plugins/packages/operations/{operationId}"},
        { "name": "preparePluginProgram", "input": "PluginProgramInput", "output": "ProgramState", "method": "POST", "path": "/plugins/programs/prepare", "deferred": true },
        { "name": "deletePluginPackage", "input": "PluginPackageInput", "output": "DeletePluginPackageOutput", "method": "DELETE", "path": "/plugins/packages/{pluginId}" },
        { "name": "cancelPluginOperation", "input": "PluginOperationInput", "output": "PluginOperation", "method": "DELETE", "path": "/plugins/packages/operations/{operationId}" },
        { "name": "managePlugin", "input": "ManagePluginInput", "output": "ManagePluginOutput", "method": "POST", "path": "/plugins/manage", "deferred": true }
    ])).unwrap() + "\n").unwrap();
    let clients = serde_json::json!([
        { "name": "getAgentPluginGrants", "input": "AgentInput", "output": "AgentPluginGrants", "method": "GET", "path": "/agents/{agentId}/plugin-grants" },
        { "name": "replaceAgentPluginGrants", "input": "ReplaceAgentPluginGrantsInput", "output": "AgentPluginGrants", "method": "PUT", "path": "/agents/{agentId}/plugin-grants" },
        {
            "name": "setAgentAvatar",
            "input": "SetAgentAvatarInput",
            "output": "Agent",
            "method": "POST",
            "path": "/agents/{agentId}/avatar/upload"
        },
        {
            "name": "listAgents",
            "input": "ListAgentsInput",
            "output": "ListAgentsOutput",
            "method": "GET",
            "path": "/agents"
        },
        {
            "name": "getAgent",
            "input": "AgentInput",
            "output": "Agent",
            "method": "GET",
            "path": "/agents/{agentId}"
        },
        {
            "name": "createAgent",
            "input": "CreateAgentInput",
            "output": "Agent",
            "method": "POST",
            "path": "/agents"
        },
        {
            "name": "replaceAgent",
            "input": "ReplaceAgentInput",
            "output": "Agent",
            "method": "PUT",
            "path": "/agents/{agentId}"
        },
        {
            "name": "deleteAgent",
            "input": "AgentInput",
            "output": "DeleteAgentOutput",
            "method": "DELETE",
            "path": "/agents/{agentId}"
        },
        {
            "name": "previewAgent",
            "input": "ReplaceAgentInput",
            "output": "AgentPreview",
            "method": "POST",
            "path": "/agents/{agentId}/preview"
        },
        {
            "name": "mergeAgents",
            "input": "MergeAgentsInput",
            "output": "MergeAgentsOutput",
            "method": "POST",
            "path": "/agents/{sourceId}/merge"
        },
        {
            "name": "getAgentAvatarConfiguration",
            "input": "ListAgentsInput",
            "output": "AvatarConfiguration",
            "method": "GET",
            "path": "/agent-avatars"
        },
        {
            "name": "generateAgentAvatar",
            "input": "AgentInput",
            "output": "Agent",
            "method": "POST",
            "path": "/agents/{agentId}/avatar/generate"
        },
        {
            "name": "listAgentAccounts",
            "input": "AgentInput",
            "output": "ListAgentAccountsOutput",
            "method": "GET",
            "path": "/agents/{agentId}/accounts"
        },
        {
            "name": "grantAgentAccount",
            "input": "AgentAccountInput",
            "output": "ListAgentAccountsOutput",
            "method": "PUT",
            "path": "/agents/{agentId}/accounts/{accountId}"
        },
        {
            "name": "revokeAgentAccount",
            "input": "AgentAccountInput",
            "output": "ListAgentAccountsOutput",
            "method": "DELETE",
            "path": "/agents/{agentId}/accounts/{accountId}"
        },
        {
            "name": "listUsableAgents",
            "input": "ListAgentsInput",
            "output": "UsableAgentsOutput",
            "method": "GET",
            "path": "/usable-agents"
        },
    ]);
    fs::write(
        root.join("agent-clients.json"),
        serde_json::to_string_pretty(&clients).unwrap() + "\n",
    )
    .unwrap();

    let agents: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/agent-contracts.json")).unwrap();
    let creates: Vec<CreateAgentInput> = agents["creates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| serde_json::from_value(value.clone()).unwrap())
        .collect();
    let views: Vec<Agent> = creates
        .iter()
        .enumerate()
        .map(|(index, input)| Agent {
            coding_agent_defaults: None,
            id: AgentId(uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap()),
            settings: input.settings.clone(),
            revision: "profile-revision".into(),
            created_at: 9007199254740991,
            avatar: if index == 0 {
                None
            } else {
                Some(AgentAvatar {
                    status: if index == 1 { "generating" } else { "failed" }.into(),
                    revision: "avatar-revision".into(),
                    url: None,
                    error: if index == 2 {
                        Some("Portrait generation was interrupted. You can try again.".into())
                    } else {
                        None
                    },
                })
            },
        })
        .collect();
    fs::write(
        root.join("agent-wire.json"),
        serde_json::to_string_pretty(&serde_json::json!({ "creates": creates, "views": views }))
            .unwrap()
            + "\n",
    )
    .unwrap();
    let projects: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/project-contracts.json"
    ))
    .unwrap();
    let creates: Vec<CreateProjectInput> = projects["creates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| serde_json::from_value(value.clone()).unwrap())
        .collect();
    let views: Vec<Project> = creates
        .iter()
        .enumerate()
        .map(|(index, input)| Project {
            id: ProjectId(uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap()),
            settings: input.settings.clone(),
            origin: "forge.example:team/project.git".into(),
            source: if index == 0 {
                None
            } else {
                Some(ProjectSource {
                    plugin_id: "forge".into(),
                    source: "repositories".into(),
                    instance: "00000000-0000-4000-8000-000000000003".into(),
                    id: "team/project".into(),
                })
            },
            revision: "00000000-0000-4000-8000-000000000004".into(),
            created_at: 9007199254740991,
        })
        .collect();
    fs::write(
        root.join("project-wire.json"),
        serde_json::to_string_pretty(&serde_json::json!({ "creates": creates, "views": views }))
            .unwrap()
            + "\n",
    )
    .unwrap();
    let clients = serde_json::json!([
        { "name": "listProjects", "input": "ListProjectsInput", "output": "ListProjectsOutput", "method": "GET", "path": "/projects" },
        { "name": "getProject", "input": "ProjectInput", "output": "Project", "method": "GET", "path": "/projects/{projectId}" },
        { "name": "createProject", "input": "CreateProjectInput", "output": "Project", "method": "POST", "path": "/projects" },
        { "name": "replaceProject", "input": "ReplaceProjectInput", "output": "Project", "method": "PUT", "path": "/projects/{projectId}" },
        { "name": "deleteProject", "input": "ProjectInput", "output": "DeleteProjectOutput", "method": "DELETE", "path": "/projects/{projectId}" }
    ]);
    fs::write(
        root.join("project-clients.json"),
        serde_json::to_string_pretty(&clients).unwrap() + "\n",
    )
    .unwrap();
    export::<ListAccountMethodsOutput>(root, Contract::Serialize);
    fs::write(
        root.join("list-account-methods.json"),
        serde_json::to_string_pretty(&serde_json::json!({ "path": LIST_ACCOUNT_METHODS_PATH }))
            .unwrap()
            + "\n",
    )
    .unwrap();
    // Canonical wire values come from the Rust serializer, including omission/null semantics.
    let corpus: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/resume-contracts.json"
    ))
    .unwrap();
    let wire: Vec<_> = corpus["valid"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| {
            let model: QualificationFixture = serde_json::from_value(value.clone()).unwrap();
            serde_json::to_value(model).unwrap()
        })
        .collect();
    fs::write(
        root.join("qualification-wire.json"),
        serde_json::to_string_pretty(&wire).unwrap() + "\n",
    )
    .unwrap();
    let descriptor = serde_json::json!({
        "id": RESUME_RUN_ID,
        "scope": RESUME_RUN_SCOPE,
        "path": RESUME_RUN_PATH,
        "description": RESUME_RUN_DESCRIPTION,
    });
    fs::write(
        root.join("resume-run.json"),
        serde_json::to_string_pretty(&descriptor).unwrap() + "\n",
    )
    .unwrap();
    export::<ReadTarget>(root, Contract::Deserialize);
    export::<ReadMark>(root, Contract::Deserialize);
    export::<MarkReadInput>(root, Contract::Deserialize);
    export::<MarkReadOutput>(root, Contract::Serialize);
    export::<ConversationSnoozeAction>(root, Contract::Deserialize);
    export::<SetConversationSnoozeInput>(root, Contract::Deserialize);
    export::<SetConversationSnoozeOutput>(root, Contract::Serialize);
    export::<GetInstallationSettingsInput>(root, Contract::Deserialize);
    export::<GetChatPlanSettingsInput>(root, Contract::Deserialize);
    export::<ChatPlanSettings>(root, Contract::Deserialize);
    export::<GetTaskStorageLimitsInput>(root, Contract::Deserialize);
    export::<TaskStorageLimits>(root, Contract::Deserialize);
    export::<CodingAgentConfigurationInput>(root, Contract::Deserialize);
    export::<EditCodingAgentConfigurationInput>(root, Contract::Deserialize);
    export::<CodingAgentSettingChange>(root, Contract::Deserialize);
    export::<CodingAgentSetting>(root, Contract::Serialize);
    export::<ManagedCodingAgentSetting>(root, Contract::Serialize);
    export::<CodingAgentConfiguration>(root, Contract::Serialize);
    export::<CodingAgentPreferences>(root, Contract::Serialize);
    export::<NativeConfigurationSnapshot>(root, Contract::Serialize);
    export::<InstallationSettings>(root, Contract::Serialize);
    export::<GetNodeRuntimeSettingsInput>(root, Contract::Deserialize);
    export::<NodeRuntimeSettings>(root, Contract::Serialize);
    export::<GetInstallationOverviewInput>(root, Contract::Deserialize);
    export::<InstallationOverview>(root, Contract::Serialize);
    export::<ListAuditInput>(root, Contract::Deserialize);
    export::<AuditEntry>(root, Contract::Serialize);
    export::<ListAuditOutput>(root, Contract::Serialize);
    let settings_clients = serde_json::json!([
        { "name": "getNodeRuntimeSettings", "input": "GetNodeRuntimeSettingsInput", "output": "NodeRuntimeSettings", "method": "GET", "path": "/nodes/settings" },
        { "name": "saveNodeRuntimeSettings", "input": "NodeRuntimeSettings", "output": "NodeRuntimeSettings", "method": "PUT", "path": "/nodes/settings" },
        { "name": "getChatPlanSettings", "input": "GetChatPlanSettingsInput", "output": "ChatPlanSettings", "method": "GET", "path": "/settings/chat-plan" },
        { "name": "saveChatPlanSettings", "input": "ChatPlanSettings", "output": "ChatPlanSettings", "method": "PUT", "path": "/settings/chat-plan" },
        { "name": "getTaskStorageLimits", "input": "GetTaskStorageLimitsInput", "output": "TaskStorageLimits", "method": "GET", "path": "/settings/task-storage" },
        { "name": "saveTaskStorageLimits", "input": "TaskStorageLimits", "output": "TaskStorageLimits", "method": "PUT", "path": "/settings/task-storage" },
        { "name": "getCodingAgentConfiguration", "input": "CodingAgentConfigurationInput", "output": "CodingAgentConfiguration", "method": "POST", "path": "/settings/coding-agents/read" },
        { "name": "previewCodingAgentConfiguration", "input": "EditCodingAgentConfigurationInput", "output": "CodingAgentConfiguration", "method": "POST", "path": "/settings/coding-agents/preview" },
        { "name": "saveCodingAgentConfiguration", "input": "EditCodingAgentConfigurationInput", "output": "CodingAgentConfiguration", "method": "PUT", "path": "/settings/coding-agents" },
        { "name": "markRead", "input": "MarkReadInput", "output": "MarkReadOutput", "method": "POST", "path": "/reads" },
        { "name": "snoozeChat", "input": "SetConversationSnoozeInput", "output": "SetConversationSnoozeOutput", "method": "POST", "path": "/snoozes" },
        { "name": "getInstallationSettings", "input": "GetInstallationSettingsInput", "output": "InstallationSettings", "method": "GET", "path": "/settings" },
        { "name": "getInstallationOverview", "input": "GetInstallationOverviewInput", "output": "InstallationOverview", "method": "GET", "path": "/overview" },
        { "name": "listAudit", "input": "ListAuditInput", "output": "ListAuditOutput", "method": "GET", "path": "/audit" }
    ]);
    fs::write(
        root.join("settings-clients.json"),
        serde_json::to_string_pretty(&settings_clients).unwrap() + "\n",
    )
    .unwrap();
}
