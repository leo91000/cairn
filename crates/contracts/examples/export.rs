use cairn_contracts::{beacon::*, *};
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};
use std::{fs, path::Path};
use ts_rs::TS;

fn write_json(root: &Path, file: &str, value: &Value) {
    fs::write(
        root.join(file),
        serde_json::to_string_pretty(value).unwrap() + "\n",
    )
    .unwrap();
}

#[derive(Default)]
struct Schemas {
    serialize: Map<String, Value>,
    deserialize: Map<String, Value>,
    roots: Map<String, Value>,
}

impl Schemas {
    // A type can have different required fields on either side of the wire.
    // Within a direction, an embedded definition must match its standalone schema.
    fn add(&mut self, name: String, contract: &Contract, mut schema: Value) {
        let (direction, definitions) = match contract {
            Contract::Deserialize => ("deserialize", &mut self.deserialize),
            Contract::Serialize => ("serialize", &mut self.serialize),
            _ => panic!("unsupported schema direction"),
        };
        let fields = schema.as_object_mut().unwrap();
        assert_eq!(
            fields.remove("$schema").unwrap(),
            "http://json-schema.org/draft-07/schema#"
        );
        assert_eq!(fields.remove("title").unwrap(), name);
        assert!(self.roots.insert(name.clone(), json!(direction)).is_none());

        let dependencies = match fields.remove("definitions") {
            Some(Value::Object(map)) => map,
            None => Map::new(),
            _ => panic!("invalid definitions in {name}"),
        };
        for (key, value) in dependencies.into_iter().chain([(name, schema)]) {
            if let Some(existing) = definitions.get(&key) {
                assert_eq!(existing, &value, "conflicting {direction} schema for {key}");
            } else {
                definitions.insert(key, value);
            }
        }
    }

    fn write(self, root: &Path) {
        write_json(
            root,
            "schemas.json",
            &json!({
                "roots": self.roots,
                "serialize": self.serialize,
                "deserialize": self.deserialize,
            }),
        );
    }
}

// Keep each route, its Rust request and response types, and transport options together.
macro_rules! clients {
    (
        $root:expr, $file:literal,
        $(
            $method:ident $path:literal => $name:ident($input:ty) -> $output:ty
            $(, {$($option:literal: $value:tt),*})?;
        )+
    ) => {{
        let config = ts_rs::Config::default();
        let routes = vec![$(
            json!({
                "name": stringify!($name),
                "method": stringify!($method),
                "path": $path,
                "input": <$input as TS>::ident(&config),
                "output": <$output as TS>::ident(&config),
                $($($option: $value,)*)?
            })
        ),+];
        write_json($root, $file, &Value::Array(routes));
    }};
}

fn opaque_self_references(schema: &mut serde_json::Value, reference: &str) {
    match schema {
        serde_json::Value::Object(fields) => {
            if fields.get("$ref").and_then(serde_json::Value::as_str) == Some(reference) {
                *schema = serde_json::json!({ "type": "object", "x-cairn-json-object": true });
                return;
            }
            for value in fields.values_mut() {
                opaque_self_references(value, reference);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                opaque_self_references(value, reference);
            }
        }
        _ => {}
    }
}

fn main() {
    let root = std::env::args().nth(1).expect("output directory");
    let root = Path::new(&root);
    fs::create_dir_all(root).unwrap();
    let mut generator = SchemaSettings::draft07().for_serialize().into_generator();
    let mut schemas = Schemas::default();
    let bundled = std::env::args().nth(2).as_deref() == Some("--bundled");
    let config = ts_rs::Config::default().with_out_dir(root.join("typescript"));

    macro_rules! export {
        ($contract:ident, $($model:ty),+ $(,)?) => {$({
            let name = <$model as TS>::ident(&config);
            let schema = cairn_contracts::schema_for::<$model>(Contract::$contract);
            if bundled {
                schemas.add(name, &Contract::$contract, schema);
            } else {
                write_json(root, &format!("{name}.json"), &schema);
            }
            <$model as TS>::export_all(&config).unwrap();
            generator.subschema_for::<$model>();
        })+};
    }

    export!(
        Deserialize,
        ListChatArtifactsInput,
        ListChatArtifactsOutput,
        ReadChatArtifactInput,
        ReadChatArtifactOutput,
        SetChatArtifactVisibilityInput,
        DeleteChatArtifactsInput,
        DeleteChatArtifactsOutput,
        Deliverable,
        ReadSkillInput,
        SkillInput,
        ListSkillsInput,
        Skill,
        SkillSource,
        SkillFile,
        SkillLimits,
        SkillBundle,
        SkillFileContent,
        SkillUpload,
        SkillImport,
        SkillArchiveChunk,
        SkillDiffLine,
        SkillSourceChange,
        SkillSourceVersion,
        SkillSourceStatus,
        SkillChange,
        EditSkillFilesInput,
        SaveSkillInput,
        ReadSkillFileInput,
        ExportSkillArchiveInput,
        StageSkillUploadInput,
        UpdateSkillSourceInput,
        DeleteSkillOutput,
        ForgetSkillSourceOutput,
        SkillMetadata,
        ImportSkillInput,
        ImportProjectInput,
        ListSourceProjectsInput,
        PluginProject,
        PluginProjectPage,
    );
    clients!(root, "skill-clients.json",
        GET "/skills" => listSkills(ListSkillsInput) -> Skill, {"array": true, "optionalQuery": ["scope"], "query": ["scope"]};
        GET "/skills/{scope}/{name}/bundle" => readSkillBundle(SkillInput) -> SkillBundle;
        GET "/skills/{scope}/{name}/file" => readSkillFile(ReadSkillFileInput) -> SkillFileContent, {"query": ["path"]};
        POST "/skills/{scope}/{name}/bundle" => editSkillFiles(EditSkillFilesInput) -> SkillBundle;
        PUT "/skills/{scope}/{name}" => saveSkill(SaveSkillInput) -> SkillMetadata;
        POST "/skills/import" => importSkill(ImportSkillInput) -> SkillImport, {"deferred": true};
        DELETE "/skills/{scope}/{name}" => deleteSkill(SkillInput) -> DeleteSkillOutput;
        GET "/skills/{scope}/{name}/archive" => exportSkillArchive(ExportSkillArchiveInput) -> SkillArchiveChunk, {"optionalQuery": ["revision"], "query": ["offset", "revision"]};
        GET "/skills/{scope}/{name}/source" => getSkillSourceStatus(SkillInput) -> SkillSourceStatus, {"deferred": true};
        POST "/skills/{scope}/{name}/source/update" => updateSkillSource(UpdateSkillSourceInput) -> SkillBundle, {"deferred": true};
        DELETE "/skills/{scope}/{name}/source" => forgetSkillSource(SkillInput) -> ForgetSkillSourceOutput;
        POST "/skills/stage" => stageSkillUpload(StageSkillUploadInput) -> SkillUpload;
        POST "/projects/import" => importProject(ImportProjectInput) -> Project, {"deferred": true};
        GET "/plugins/{pluginId}/projects" => listSourceProjects(ListSourceProjectsInput) -> PluginProjectPage, {"deferred": true, "query": ["source", "instance", "page", "query"]};
    );
    export!(
        Deserialize,
        CodingAgentAccount,
        CodingAgentAccounts,
        AccountUsage,
        AccountWindow,
        AntigravityQuota,
        AntigravityQuotaWindow,
        AccountResets,
        AccountSignIn,
        ListAccountsInput,
        AccountInput,
        AccountSettings,
        ReplaceAccountInput,
        OrderAccountsInput,
        ConnectAccountInput,
        ReplaceAccountKeyInput,
        AccountCodeInput,
        AccountMutationOutput,
        ApiKeyProvider,
        AccountProviderInput,
        ConnectAccountOutput,
        ModelCatalog,
        CodingAgentModel,
        ModelRoute,
        ServiceTier,
        ReasoningOption,
        ListModelsInput,
        AccountProvidersOutput,
        AccountSignInProgressOutput,
        AccountSignInProgress,
        OrderAccountsOutput,
        RefreshAccountsOutput,
    );
    clients!(root, "account-clients.json",
        GET "/{provider}/models" => listModels(ListModelsInput) -> ModelCatalog, {"optionalQuery": ["availabilityOnly"], "query": ["availabilityOnly"]};
        GET "/{provider}/model-availability" => listModelAvailability(ListModelsInput) -> ModelCatalog;
        GET "/accounts/providers/{provider}" => listCodingAgentAccountProviders(AccountProviderInput) -> AccountProvidersOutput;
        GET "/accounts/sign-in" => getCodingAgentAccountSignIn(ListAccountsInput) -> AccountSignInProgressOutput;
        GET "/accounts" => listCodingAgentAccounts(ListAccountsInput) -> CodingAgentAccounts;
        POST "/accounts/refresh" => refreshCodingAgentAccounts(ListAccountsInput) -> RefreshAccountsOutput;
        POST "/accounts" => connectCodingAgentAccount(ConnectAccountInput) -> ConnectAccountOutput;
        POST "/accounts/{accountId}/sign-in" => reconnectCodingAgentAccount(AccountInput) -> ConnectAccountOutput;
        POST "/accounts/{accountId}/api-key" => replaceCodingAgentAccountKey(ReplaceAccountKeyInput) -> ConnectAccountOutput;
        PUT "/accounts/{accountId}" => replaceCodingAgentAccount(ReplaceAccountInput) -> CodingAgentAccount;
        POST "/accounts/order" => orderCodingAgentAccounts(OrderAccountsInput) -> OrderAccountsOutput;
        DELETE "/accounts/{accountId}" => deleteCodingAgentAccount(AccountInput) -> AccountMutationOutput;
        POST "/accounts/sign-in/code" => submitCodingAgentAccountCode(AccountCodeInput) -> AccountMutationOutput;
        DELETE "/accounts/sign-in" => cancelCodingAgentAccountSignIn(ListAccountsInput) -> AccountMutationOutput;
    );

    export!(
        Deserialize,
        DelegationProject,
        DelegationWorkspace,
        DelegateTaskInput,
        TaskCancelInput,
        TaskStatusInput,
        DelegatedTask,
        TaskStatusOutput,
    );

    export!(
        Deserialize,
        WithdrawQuestionInput,
        AskQuestionsOutput,
        PendingQuestion,
        PendingQuestionsOutput,
    );

    export!(
        Deserialize,
        ChatQuestion,
        QuestionField,
        QuestionOption,
        QuestionAnswer,
        QuestionAnswerInput,
        AskQuestionsInput,
        ChatQuestionInput,
        AnswerChatQuestionInput,
        ListChatQuestionsOutput,
        ChatSideQuestion,
        SideQuestionInput,
        AskChatSideQuestionInput,
        ChatSideQuestionInput,
        ListChatSideQuestionsOutput,
        WaitForOutput,
        ChatWakeup,
        WaitExternalCondition,
        WaitResult,
        WaitCondition,
        TimeCondition,
        WaitObservation,
        WaitObservationMember,
        WaitDisplay,
        WaitResultDisplay,
        WaitMemberProgress,
        PluginWaitData,
    );

    export!(
        Deserialize,
        ChatShare,
        SharedMessage,
        SharedFile,
        SharedConversation,
        SetChatShareInput,
        ConversationRetention,
        SetConversationRetentionInput,
        GetConversationRetentionInput,
        ChatExecution,
        CodingAgentOptions,
        SwitchChatCodingAgentInput,
        EditChatMessageInput,
        ChatMessageReference,
        ResolveChatDeliveryInput,
        ChatDeliveryResolution,
        ListChatsInput,
        GetChatInput,
        ReadChatContentInput,
        ChatContentOutput,
        GetChatOutput,
        ListChatsOutput,
        DeleteChatMessageOutput,
        ConversationId,
        ComparisonCandidate,
        PreviewModelComparisonInput,
        ComparisonBase,
        StartModelComparisonInput,
        UpdateModelComparisonInput,
        ModelComparison,
        ComparisonResult,
        CreateChatInput,
        ChatInput,
        PlanApproval,
        ResumeChatInput,
        ResumeChatWaitInput,
        ChatMessageInput,
        SendChatMessageInput,
        ForkChatInput,
        RenameChatInput,
        SetChatPausedInput,
        ConfirmChatInput,
        UploadChatAttachmentInput,
        ChatAttachment,
        ChatMessage,
        Chat,
        ChatCompaction,
        ChatGoal,
        ChatFollowup,
        UpdateChatFollowupInput,
        GithubProject,
        GithubLink,
        GithubLinks,
        ListGithubLinksInput,
        UpdateGithubLinksInput,
        UpdateChatGoalInput,
        ChatRequester,
        ConversationRequester,
        CodingAgentSwitch,
        ChatFallback,
        ContextUsage,
        ExecutionNode,
        NodeConfiguration,
        NodeCapabilities,
        NodeResources,
    );
    export!(Serialize, ExecutionResources);
    export!(
        Deserialize,
        NativeModeRequest,
        NativeModeObserved,
        NativeModeProposal,
        NodeStoragePolicy,
        NodeDiskAccounting,
        NodeAgent,
        NodeUsage,
        StaleDisks,
        NativeCaller,
        NativeModePreview,
        NativeModeChange,
        ChangeNativeNodeModeInput,
        NativeModeChangeOutput,
        CreateNodeEnrollmentInput,
        UpdateNodeInput,
        UpdateNodeStorageInput,
        DeleteStaleDisksInput,
        GetStaleDiskCleanupInput,
        StaleDiskCleanup,
        RevokeNodeInput,
        NodeRevocation,
        NodeEnrollment,
        ListNodesInput,
        NodeInput,
    );
    clients!(root, "chat-clients.json",
        POST "/chats/{chatId}/delete-artifacts" => deleteChatArtifacts(DeleteChatArtifactsInput) -> DeleteChatArtifactsOutput;
        GET "/chats/{chatId}/share" => getChatShare(ChatInput) -> ChatShare;
        PUT "/chats/{chatId}/share" => setChatShare(SetChatShareInput) -> ChatShare;
        DELETE "/chats/{chatId}/share" => revokeChatShare(ChatInput) -> ChatShare;
        POST "/chats/{chatId}/questions/{questionId}/answer" => answerChatQuestion(AnswerChatQuestionInput) -> ChatQuestion, {"bodyField": "answer"};
        POST "/chats/{chatId}/questions/{questionId}/cancel" => cancelChatQuestion(ChatQuestionInput) -> ChatQuestion;
        POST "/chats/{chatId}/side-questions" => askChatSideQuestion(AskChatSideQuestionInput) -> ChatSideQuestion, {"bodyField": "question"};
        POST "/chats/{chatId}/side-questions/{sideQuestionId}/cancel" => cancelChatSideQuestion(ChatSideQuestionInput) -> ChatSideQuestion;
        GET "/settings/conversations" => getConversationRetention(GetConversationRetentionInput) -> ConversationRetention;
        PUT "/settings/conversations" => setConversationRetention(SetConversationRetentionInput) -> ConversationRetention;
        POST "/chats/comparison/preview" => previewModelComparison(PreviewModelComparisonInput) -> ComparisonBase;
        POST "/chats/comparison" => startModelComparison(StartModelComparisonInput) -> ModelComparison;
        GET "/chats/{chatId}/comparison" => getModelComparison(ChatInput) -> ModelComparison;
        POST "/chats/{chatId}/comparison" => updateModelComparison(UpdateModelComparisonInput) -> ModelComparison;
        POST "/chats" => createChat(CreateChatInput) -> Chat;
        GET "/chats/{chatId}" => getChat(ChatInput) -> Chat;
        POST "/chats/{chatId}/messages" => sendChatMessage(SendChatMessageInput) -> ChatMessage, {"bodyField": "message"};
        PUT "/chats/{chatId}/messages/{messageId}" => editChatMessage(EditChatMessageInput) -> ChatMessage, {"bodyField": "message"};
        POST "/chats/{chatId}/messages/{messageId}/resolve" => resolveChatDelivery(ResolveChatDeliveryInput) -> ChatDeliveryResolution;
        DELETE "/chats/{chatId}/messages/{messageId}" => deleteChatMessage(ChatMessageReference) -> DeleteChatMessageOutput;
        POST "/chats/{chatId}/fork" => forkChat(ForkChatInput) -> Chat;
        PUT "/chats/{chatId}" => renameChat(RenameChatInput) -> Chat;
        POST "/chats/{chatId}/pause" => setChatPaused(SetChatPausedInput) -> Chat;
        POST "/chats/{chatId}/stop" => stopChat(ChatInput) -> Chat;
        POST "/chats/{chatId}/compact" => compactChat(ChatInput) -> Chat;
        GET "/github-links" => listGithubLinks(ListGithubLinksInput) -> GithubLinks, {"optionalQuery": ["chatId", "repository", "number", "alertsOnly"], "query": ["chatId", "repository", "number", "alertsOnly"]};
        POST "/chats/{chatId}/github-links" => updateGithubLinks(UpdateGithubLinksInput) -> GithubLinks;
        POST "/chats/{chatId}/followups" => updateChatFollowup(UpdateChatFollowupInput) -> ChatFollowup;
        POST "/chats/{chatId}/goal" => updateChatGoal(UpdateChatGoalInput) -> Chat;
        POST "/chats/{chatId}/resume" => resumeChat(ResumeChatInput) -> ConversationExecution;
        GET "/chats/{chatId}/coding-agent" => getChatCodingAgentOptions(ChatInput) -> CodingAgentOptions;
        POST "/chats/{chatId}/coding-agent" => switchChatCodingAgent(SwitchChatCodingAgentInput) -> Chat;
        GET "/chats/{chatId}/history" => readChatHistory(ReadChatHistoryInput) -> HistoryPage, {"query": ["before", "history"]};
        POST "/chats/{chatId}/activity" => readChatActivity(ReadChatActivityInput) -> ChatActivityPage;
        POST "/chats/{chatId}/wait/resume" => resumeChatWait(ResumeChatWaitInput) -> Chat;
        DELETE "/chats/{chatId}" => deleteChat(ConfirmChatInput) -> Chat;
    );

    export!(Deserialize, GetPlacementInput, ConfigurePlacementInput);
    export!(Serialize, ConversationPlacement);
    export!(Deserialize, MoveToNodeInput);
    export!(Serialize, MoveToNodeOutput, NodeMoveStarted);
    export!(Deserialize, NodeMoveOperationInput);
    export!(Serialize, NodeMoveOperation);
    export!(Deserialize, ReleaseExclusiveInput, AcquireExclusiveInput);
    export!(Serialize, ExclusiveReservation, ExclusiveStatusOutput);
    clients!(root, "node-clients.json",
        GET "/nodes/placement/{chatId}" => getConversationPlacement(GetPlacementInput) -> ConversationPlacement;
        PUT "/nodes/placement/{chatId}" => configureConversationPlacement(ConfigurePlacementInput) -> ConversationPlacement;
        POST "/nodes/placement/{chatId}/move" => moveConversationToNode(MoveToNodeInput) -> MoveToNodeOutput;
        POST "/nodes/reservations/exclusive/{reservationId}/release" => releaseNodeReservation(ReleaseExclusiveInput) -> ExclusiveReservation;
        GET "/nodes" => listNodes(ListNodesInput) -> ExecutionNode, {"array": true};
        GET "/nodes/native-callers" => listNativeCallers(ListNodesInput) -> NativeCaller, {"array": true};
        PUT "/nodes/{nodeId}" => updateNode(UpdateNodeInput) -> ExecutionNode, {"bodyField": "node"};
        POST "/nodes/{nodeId}/native-mode" => changeNativeNodeMode(ChangeNativeNodeModeInput) -> NativeModeChangeOutput, {"bodyField": "change"};
        POST "/nodes/enrollments" => createNodeEnrollment(CreateNodeEnrollmentInput) -> NodeEnrollment;
        PUT "/nodes/{nodeId}/storage" => updateNodeStorage(UpdateNodeStorageInput) -> ExecutionNode;
        POST "/nodes/{nodeId}/stale-disks/delete" => deleteStaleDisks(DeleteStaleDisksInput) -> StaleDiskCleanup;
        GET "/nodes/{nodeId}/stale-disks/{operationId}" => getStaleDiskCleanup(GetStaleDiskCleanupInput) -> StaleDiskCleanup;
        POST "/nodes/{nodeId}/revoke" => revokeNode(RevokeNodeInput) -> NodeRevocation;
    );
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/run-contracts.json")).unwrap();
    let states: Vec<ExecutionState> = serde_json::from_value(corpus["states"].clone()).unwrap();
    let retries: Vec<Retry> = serde_json::from_value(corpus["retries"].clone()).unwrap();
    write_json(
        root,
        "run-wire.json",
        &json!({ "states": states, "retries": retries }),
    );
    export!(Deserialize, ChatEvent);
    export!(Serialize, ChatHistoryWindowOutput);
    export!(
        Deserialize,
        ReadChatHistoryInput,
        HistoryPage,
        ReadChatActivityInput,
        ChatActivityPage
    );
    export!(Serialize, TimelineEntry, LargeTimelineReference);
    export!(Deserialize, ReadLargeTimelineInput);
    export!(Serialize, TimelineChange);
    export!(Deserialize, ReadChatTimelineInput);
    export!(
        Serialize,
        ChatTimelineOutput,
        ConversationExecution,
        TurnTiming,
        DiskWait,
        ExecutionState,
        Retry,
        CancelChatOutput,
    );
    export!(Deserialize, ResumeExecutionSelection);
    export!(Serialize, QualificationFixture);
    export!(
        Deserialize,
        CreateProjectInput,
        ReplaceProjectInput,
        ProjectInput,
        ListProjectsInput,
    );
    export!(Serialize, ListProjectsOutput, Project, DeleteProjectOutput);
    export!(Deserialize, CreateAgentInput);
    export!(Serialize, AgentPluginGrants);
    export!(
        Deserialize,
        ReplaceAgentPluginGrantsInput,
        ReplaceAgentInput,
        SetAgentAvatarInput,
        AgentInput,
        ListAgentsInput,
    );
    export!(
        Serialize,
        ListAgentsOutput,
        Agent,
        DeleteAgentOutput,
        AvatarConfiguration,
        AgentPreview,
    );
    export!(Deserialize, MergeAgentsInput);
    export!(Serialize, MergeAgentsOutput);
    export!(Deserialize, AgentAccountInput);
    export!(
        Serialize,
        ListAgentAccountsOutput,
        UsableAgentsOutput,
        AgentBrowserProfile,
        DeleteAgentBrowserProfileOutput,
        HookRule,
        HookRuleSummary,
        HookRuleVersion,
        HookRuleCatalog,
    );
    export!(Deserialize, ListHookRulesInput);
    export!(Serialize, ListHookRulesOutput);
    export!(
        Deserialize,
        HookRuleInput,
        CreateHookRuleInput,
        ReplaceHookRuleInput,
        SetHookRuleEnabledInput,
        SetHookRuleEmergencyPauseInput,
        DuplicateHookRuleInput,
    );
    export!(Deserialize, ListHookRuleVersionsInput);
    export!(Serialize, DeleteHookRuleOutput, ListHookRuleVersionsOutput);
    export!(Deserialize, ValidateHookRuleInput);
    export!(Serialize, ValidateHookRuleOutput);
    export!(Deserialize, TryHookRuleInput);
    export!(Serialize, TryHookRuleOutput);
    export!(Deserialize, GetHookRuleCatalogInput);
    export!(Serialize, HookRuleOverlap);
    export!(Serialize, HookRuleTriggering);
    export!(Deserialize, ListHookRuleTriggeringsInput);
    export!(Serialize, ListHookRuleTriggeringsOutput);
    export!(Deserialize, ListHookRuleRunsInput);
    export!(
        Serialize,
        HookRuleRun,
        HookRuleOccurrence,
        ListHookRuleRunsOutput
    );
    export!(
        Deserialize,
        HookRuleTriggeringInput,
        ListHookRuleTemplatesInput
    );
    export!(Serialize, ListHookRuleTemplatesOutput);
    export!(Deserialize, InstallHookRuleTemplateInput);
    export!(Serialize, InstallHookRuleTemplateOutput);
    export!(Deserialize, SchedulePreviewInput);
    export!(Serialize, SchedulePreviewOutput, ConversationTaskSnapshot);
    clients!(root, "rule-clients.json",
        GET "/hook-rules" => listHookRules(ListHookRulesInput) -> ListHookRulesOutput, {"optionalQuery": ["agentId", "instanceId"], "query": ["agentId", "instanceId"]};
        GET "/hook-rules/catalog" => getHookRuleCatalog(GetHookRuleCatalogInput) -> HookRuleCatalog, {"optionalQuery": ["agentId"], "query": ["agentId"]};
        POST "/hook-rules/validate" => validateHookRule(ValidateHookRuleInput) -> ValidateHookRuleOutput;
        POST "/hook-rules/try" => tryHookRule(TryHookRuleInput) -> TryHookRuleOutput;
        POST "/hook-rules/schedule/preview" => previewSchedule(SchedulePreviewInput) -> SchedulePreviewOutput;
        GET "/hook-rules/templates" => listHookRuleTemplates(ListHookRuleTemplatesInput) -> ListHookRuleTemplatesOutput, {"optionalQuery": ["instanceId"], "query": ["instanceId"]};
        GET "/hook-rules/runs" => listHookRuleRuns(ListHookRuleRunsInput) -> ListHookRuleRunsOutput, {"optionalQuery": ["ruleId"], "query": ["from", "to", "ruleId"]};
        POST "/hook-rules/templates/install" => installHookRuleTemplate(InstallHookRuleTemplateInput) -> InstallHookRuleTemplateOutput;
        GET "/hook-rules/{ruleId}" => getHookRule(HookRuleInput) -> HookRule;
        GET "/hook-rules/{ruleId}/versions" => listHookRuleVersions(ListHookRuleVersionsInput) -> ListHookRuleVersionsOutput, {"optionalQuery": ["cursor"], "query": ["cursor"]};
        GET "/hook-rules/{ruleId}/triggerings" => listHookRuleTriggerings(ListHookRuleTriggeringsInput) -> ListHookRuleTriggeringsOutput, {"optionalQuery": ["cursor"], "query": ["cursor"]};
        GET "/hook-rule-triggerings/{triggeringId}" => getHookRuleTriggering(HookRuleTriggeringInput) -> HookRuleTriggering;
        POST "/hook-rules" => createHookRule(CreateHookRuleInput) -> HookRule;
        PUT "/hook-rules/{ruleId}" => replaceHookRule(ReplaceHookRuleInput) -> HookRule;
        POST "/hook-rules/{ruleId}/enabled" => setHookRuleEnabled(SetHookRuleEnabledInput) -> HookRule;
        POST "/hook-rules/{ruleId}/emergency-pause" => setHookRuleEmergencyPause(SetHookRuleEmergencyPauseInput) -> HookRule;
        POST "/hook-rules/{ruleId}/budget" => liftHookRuleBudget(HookRuleInput) -> HookRule;
        POST "/hook-rules/{ruleId}/run" => runHookRule(HookRuleInput) -> HookRuleTriggering;
        POST "/hook-rules/{ruleId}/duplicate" => duplicateHookRule(DuplicateHookRuleInput) -> HookRule;
        DELETE "/hook-rules/{ruleId}" => deleteHookRule(HookRuleInput) -> DeleteHookRuleOutput;
    );
    export!(
        Deserialize,
        McpInput,
        McpIdInput,
        TestMcpInput,
        TestMcpAtRevisionInput,
        UpdateMcpInput,
        ListMcpsInput,
        BeginMcpInput,
        ProbeMcpInput,
    );
    export!(
        Serialize,
        McpView,
        ListMcpsOutput,
        McpMutationOutput,
        BeginMcpOutput,
        McpConnectionStatus,
        ProbeMcpOutput,
    );
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/mcp-contracts.json")).unwrap();
    let creates: Vec<McpInput> = serde_json::from_value(corpus["creates"].clone()).unwrap();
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
    write_json(
        root,
        "mcp-wire.json",
        &json!({ "creates": creates, "replacements": replacements }),
    );
    clients!(root, "mcp-clients.json",
        GET "/mcps" => listMcps(ListMcpsInput) -> ListMcpsOutput;
        POST "/mcps" => createMcp(McpInput) -> McpView;
        PUT "/mcps/{id}" => updateMcp(UpdateMcpInput) -> McpView;
        DELETE "/mcps/{id}" => deleteMcp(McpIdInput) -> McpMutationOutput;
        POST "/mcps/probe" => probeMcp(ProbeMcpInput) -> ProbeMcpOutput;
        POST "/mcps/{id}/test-at-revision" => testMcpAtRevision(TestMcpAtRevisionInput) -> McpView;
        POST "/mcps/{id}/disconnect" => disconnectMcp(McpIdInput) -> McpMutationOutput;
        POST "/mcps/{id}/connect" => beginMcpConnection(BeginMcpInput) -> BeginMcpOutput;
        POST "/mcps/{id}/callback" => mcpConnectionStatus(McpIdInput) -> McpConnectionStatus;
        POST "/mcps/{id}/cancel" => cancelMcpConnection(McpIdInput) -> McpMutationOutput;
    );
    export!(Deserialize, ListPluginPackagesInput);
    export!(
        Serialize,
        DeletePluginPackageOutput,
        PluginManifest,
        PluginSetup,
        PackageVersion,
        PluginEntry,
        PluginCatalog,
        ProgramRelease,
        InstalledProgram,
        ProgramState,
    );
    export!(Deserialize, ListPluginResourcesInput);
    export!(Serialize, ListPluginResourcesOutput);
    export!(Deserialize, ResolvePluginResourceInput);
    export!(Serialize, ResolvePluginResourceOutput);
    export!(Deserialize, ListPluginProgramsInput);
    export!(Serialize, ListPluginProgramsOutput);
    export!(
        Deserialize,
        InstallPluginPackageInput,
        ApprovePluginPackageInput,
        ActivatePluginPackageInput,
        PluginPackageInput,
        PluginOperationInput,
        PluginProgramInput,
    );
    export!(
        Serialize,
        PluginOperationResult,
        PluginOperation,
        PluginOperationStarted,
        PluginConnection,
    );
    export!(
        Deserialize,
        PluginConfiguration,
        PluginFormInput,
        PluginActionInput,
        PluginEnabledInput,
        PluginInstanceInput,
        ManagePluginInput,
    );
    export!(
        Serialize,
        ListPluginInstancesOutput,
        ManagePluginOutput,
        PluginFormResult
    );
    let plugin_corpus: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/plugin-contracts.json"
    ))
    .unwrap();
    let plugin_inputs: Vec<ManagePluginInput> =
        serde_json::from_value(plugin_corpus["inputs"].clone()).unwrap();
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
    write_json(
        root,
        "plugin-wire.json",
        &json!({ "inputs": plugin_inputs, "outputs": plugin_outputs }),
    );
    clients!(root, "plugin-clients.json",
        GET "/plugins" => listPluginPackages(ListPluginPackagesInput) -> PluginCatalog;
        POST "/plugins/packages" => installPluginPackage(InstallPluginPackageInput) -> PackageVersion;
        POST "/plugins/packages/{pluginId}/approve" => approvePluginPackage(ApprovePluginPackageInput) -> PackageVersion, {"deferred": true};
        POST "/plugins/packages/{pluginId}/activate" => activatePluginPackage(ActivatePluginPackageInput) -> PackageVersion, {"deferred": true};
        GET "/plugins/resources/operations/{operationId}" => getPluginResourceOperation(PluginOperationInput) -> PluginOperation;
        GET "/plugins/{pluginId}/connections/{instanceId}/resources" => listPluginResources(ListPluginResourcesInput) -> ListPluginResourcesOutput, {"deferred": true, "optionalQuery": ["agentId"], "query": ["resourceType", "page", "query", "agentId"]};
        GET "/plugins/{pluginId}/connections/{instanceId}/resources/ancestors" => resolvePluginResource(ResolvePluginResourceInput) -> ResolvePluginResourceOutput, {"deferred": true, "optionalQuery": ["agentId"], "query": ["resourceType", "id", "agentId"]};
        GET "/plugins/{pluginId}/programs" => listPluginPrograms(ListPluginProgramsInput) -> ListPluginProgramsOutput;
        GET "/plugins/packages/operations/{operationId}" => getPluginOperation(PluginOperationInput) -> PluginOperation;
        POST "/plugins/programs/prepare" => preparePluginProgram(PluginProgramInput) -> ProgramState, {"deferred": true};
        DELETE "/plugins/packages/{pluginId}" => deletePluginPackage(PluginPackageInput) -> DeletePluginPackageOutput;
        DELETE "/plugins/packages/operations/{operationId}" => cancelPluginOperation(PluginOperationInput) -> PluginOperation;
        POST "/plugins/manage" => managePlugin(ManagePluginInput) -> ManagePluginOutput, {"deferred": true};
    );
    clients!(root, "agent-clients.json",
        GET "/agents/{agentId}/plugin-grants" => getAgentPluginGrants(AgentInput) -> AgentPluginGrants;
        PUT "/agents/{agentId}/plugin-grants" => replaceAgentPluginGrants(ReplaceAgentPluginGrantsInput) -> AgentPluginGrants;
        POST "/agents/{agentId}/avatar/upload" => setAgentAvatar(SetAgentAvatarInput) -> Agent;
        GET "/agents" => listAgents(ListAgentsInput) -> ListAgentsOutput;
        GET "/agents/{agentId}" => getAgent(AgentInput) -> Agent;
        POST "/agents" => createAgent(CreateAgentInput) -> Agent;
        PUT "/agents/{agentId}" => replaceAgent(ReplaceAgentInput) -> Agent;
        DELETE "/agents/{agentId}" => deleteAgent(AgentInput) -> DeleteAgentOutput;
        POST "/agents/{agentId}/preview" => previewAgent(ReplaceAgentInput) -> AgentPreview;
        POST "/agents/{sourceId}/merge" => mergeAgents(MergeAgentsInput) -> MergeAgentsOutput;
        GET "/agent-avatars" => getAgentAvatarConfiguration(ListAgentsInput) -> AvatarConfiguration;
        POST "/agents/{agentId}/avatar/generate" => generateAgentAvatar(AgentInput) -> Agent;
        GET "/agents/{agentId}/accounts" => listAgentAccounts(AgentInput) -> ListAgentAccountsOutput;
        GET "/agents/{agentId}/browser-profile" => getAgentBrowserProfile(AgentInput) -> AgentBrowserProfile;
        DELETE "/agents/{agentId}/browser-profile" => deleteAgentBrowserProfile(AgentInput) -> DeleteAgentBrowserProfileOutput;
        PUT "/agents/{agentId}/accounts/{accountId}" => grantAgentAccount(AgentAccountInput) -> ListAgentAccountsOutput;
        DELETE "/agents/{agentId}/accounts/{accountId}" => revokeAgentAccount(AgentAccountInput) -> ListAgentAccountsOutput;
        GET "/usable-agents" => listUsableAgents(ListAgentsInput) -> UsableAgentsOutput;
    );

    let agents: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/agent-contracts.json")).unwrap();
    let creates: Vec<CreateAgentInput> = serde_json::from_value(agents["creates"].clone()).unwrap();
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
    write_json(
        root,
        "agent-wire.json",
        &json!({ "creates": creates, "views": views }),
    );
    let projects: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/project-contracts.json"
    ))
    .unwrap();
    let creates: Vec<CreateProjectInput> =
        serde_json::from_value(projects["creates"].clone()).unwrap();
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
    write_json(
        root,
        "project-wire.json",
        &json!({ "creates": creates, "views": views }),
    );
    clients!(root, "project-clients.json",
        GET "/projects" => listProjects(ListProjectsInput) -> ListProjectsOutput;
        GET "/projects/{projectId}" => getProject(ProjectInput) -> Project;
        POST "/projects" => createProject(CreateProjectInput) -> Project;
        PUT "/projects/{projectId}" => replaceProject(ReplaceProjectInput) -> Project;
        DELETE "/projects/{projectId}" => deleteProject(ProjectInput) -> DeleteProjectOutput;
    );
    export!(Serialize, ListAccountMethodsOutput);
    write_json(
        root,
        "list-account-methods.json",
        &json!({ "path": LIST_ACCOUNT_METHODS_PATH }),
    );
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
    write_json(root, "qualification-wire.json", &Value::Array(wire));
    export!(Deserialize, ReadTarget, ReadMark, MarkReadInput);
    export!(Serialize, MarkReadOutput);
    export!(
        Deserialize,
        SearchSource,
        SearchAnchor,
        SearchChatsInput,
        OrganizationAction,
        OrganizeChatsInput,
        SnoozeTrigger
    );
    export!(
        Serialize,
        SearchHit,
        SearchChatsOutput,
        ConversationGroup,
        OrganizeChatsOutput
    );
    export!(
        Deserialize,
        ConversationSnoozeAction,
        SetConversationSnoozeInput
    );
    export!(Serialize, SetConversationSnoozeOutput);
    export!(
        Deserialize,
        GetInstallationSettingsInput,
        GetChatPlanSettingsInput,
        ChatPlanSettings,
        GetBuildCacheSettingsInput,
        BuildCacheSettings,
        GetTaskStorageLimitsInput,
        TaskStorageLimits,
        CodingAgentConfigurationInput,
        EditCodingAgentConfigurationInput,
        CodingAgentSettingChange,
    );
    export!(
        Serialize,
        CodingAgentSetting,
        ManagedCodingAgentSetting,
        CodingAgentConfiguration,
        CodingAgentPreferences,
        NativeConfigurationSnapshot,
        InstallationSettings,
    );
    export!(Deserialize, GetNodeRuntimeSettingsInput);
    export!(Serialize, NodeRuntimeSettings);
    export!(Deserialize, GetInstallationOverviewInput);
    export!(Serialize, InstallationOverview);
    export!(Deserialize, ListAuditInput);
    export!(Serialize, AuditEntry, ListAuditOutput);
    clients!(root, "settings-clients.json",
        GET "/nodes/settings" => getNodeRuntimeSettings(GetNodeRuntimeSettingsInput) -> NodeRuntimeSettings;
        PUT "/nodes/settings" => saveNodeRuntimeSettings(NodeRuntimeSettings) -> NodeRuntimeSettings;
        GET "/settings/chat-plan" => getChatPlanSettings(GetChatPlanSettingsInput) -> ChatPlanSettings;
        PUT "/settings/chat-plan" => saveChatPlanSettings(ChatPlanSettings) -> ChatPlanSettings;
        GET "/settings/build-cache" => getBuildCacheSettings(GetBuildCacheSettingsInput) -> BuildCacheSettings;
        PUT "/settings/build-cache" => saveBuildCacheSettings(BuildCacheSettings) -> BuildCacheSettings;
        GET "/settings/task-storage" => getTaskStorageLimits(GetTaskStorageLimitsInput) -> TaskStorageLimits;
        PUT "/settings/task-storage" => saveTaskStorageLimits(TaskStorageLimits) -> TaskStorageLimits;
        POST "/settings/coding-agents/read" => getCodingAgentConfiguration(CodingAgentConfigurationInput) -> CodingAgentConfiguration;
        POST "/settings/coding-agents/preview" => previewCodingAgentConfiguration(EditCodingAgentConfigurationInput) -> CodingAgentConfiguration;
        PUT "/settings/coding-agents" => saveCodingAgentConfiguration(EditCodingAgentConfigurationInput) -> CodingAgentConfiguration;
        POST "/reads" => markRead(MarkReadInput) -> MarkReadOutput;
        POST "/snoozes" => snoozeChat(SetConversationSnoozeInput) -> SetConversationSnoozeOutput;
        POST "/chats/search" => searchChats(SearchChatsInput) -> SearchChatsOutput;
        POST "/chats/organize" => organizeChats(OrganizeChatsInput) -> OrganizeChatsOutput;
        GET "/settings" => getInstallationSettings(GetInstallationSettingsInput) -> InstallationSettings;
        GET "/overview" => getInstallationOverview(GetInstallationOverviewInput) -> InstallationOverview;
        GET "/audit" => listAudit(ListAuditInput) -> ListAuditOutput;
    );
    if bundled {
        schemas.write(root);
    }
    let mut definitions = generator.take_definitions(true);
    // Kotlin consumes run views as well as emitting commands. Honor Rust's
    // deserialization defaults (notably absent nullable timestamps in summaries).
    // The public output schemas above still describe the serialized wire shape.
    let mut account_decoder = SchemaSettings::draft07().for_deserialize().into_generator();
    account_decoder.subschema_for::<CodingAgentAccounts>();
    account_decoder.subschema_for::<ModelCatalog>();
    for (name, schema) in account_decoder.take_definitions(true) {
        if name != "AgentProvider" {
            definitions.insert(name, schema);
        }
    }
    let mut chat_decoder = SchemaSettings::draft07().for_deserialize().into_generator();
    chat_decoder.subschema_for::<Chat>();
    for (name, schema) in chat_decoder.take_definitions(true) {
        if matches!(
            name.as_str(),
            "Chat"
                | "ChatMessage"
                | "ChatAttachment"
                | "ChatCompaction"
                | "CodingAgentSwitch"
                | "ChatFallback"
                | "ChatRequester"
                | "ChatRuleOrigin"
                | "ConversationRequester"
                | "ContextUsage"
        ) {
            definitions.insert(name, schema);
        }
    }
    let mut artifact_decoder = SchemaSettings::draft07().for_deserialize().into_generator();
    artifact_decoder.subschema_for::<Deliverable>();
    for (name, schema) in artifact_decoder.take_definitions(true) {
        definitions.insert(name, schema);
    }
    let mut node_decoder = SchemaSettings::draft07().for_deserialize().into_generator();
    node_decoder.subschema_for::<ExecutionNode>();
    node_decoder.subschema_for::<ConversationPlacement>();
    for (name, schema) in node_decoder.take_definitions(true) {
        definitions.insert(name, schema);
    }
    let mut execution_decoder = SchemaSettings::draft07().for_deserialize().into_generator();
    execution_decoder.subschema_for::<ConversationExecution>();
    for (name, schema) in execution_decoder.take_definitions(true) {
        if matches!(
            name.as_str(),
            "ConversationExecution"
                | "TurnTiming"
                | "DiskWait"
                | "ExecutionState"
                | "ConversationSnapshot"
                | "ConversationSkill"
                | "ConversationWorkspace"
                | "ConversationTaskSnapshot"
                | "Retry"
                | "Cause"
        ) {
            definitions.insert(name, schema);
        }
    }
    // The Kotlin generator refuses recursive references. A rule's nested steps and
    // conditions stay typed in Rust, TypeScript and MCP; Kotlin decodes them on demand.
    for name in ["RuleNode", "RuleCondition"] {
        if let Some(definition) = definitions.get_mut(name) {
            opaque_self_references(definition, &format!("#/definitions/{name}"));
        }
    }
    let schema = serde_json::json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "definitions": definitions,
    });
    write_json(root, "models.json", &schema);
}
