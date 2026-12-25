//! B3 resource commands. HTTP, public MCP and execution grants share these
//! handlers, including the existing bundle editor and bounded file transports.
use super::{ResumeContext, decode};
use crate::validation::text;
use crate::{
    error::{Error, Result},
    service::Service,
    skills::{self, lifecycle::Authority, repository::Catalog, sources},
};
use cairn_contracts::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;

crate::capabilities::operations! {
    ResourceOperation, ResourceOperationId, RESOURCE_OPERATIONS, resource_operation;
    ImportProject = "import_project", "manage" [outside], ImportProjectInput => PluginOperationStarted,
        "Import a project through an already authorized plugin instance. Does not grant project or plugin access to the caller. Returns an operation id; poll get_plugin_operation.";
    ListSourceProjects = "list_source_projects", "manage" [outside], ListSourceProjectsInput => PluginOperationStarted,
        "List a bounded page of projects from an already authorized plugin instance. Returns an operation id; poll get_plugin_operation.";
    ListSkills = "list_skills", "read" [outside], ListSkillsInput => Vec<Skill>,
        "List skills, source metadata and usage. Optional scope is global or a project UUID; omit it to list all scopes.";
    ReadSkill = "read_skill", "read" [outside], ReadSkillInput => ReadSkillOutput,
        "Read a skill bundle, or one file when path is supplied. Scope defaults to global.";
    SaveSkill = "save_skill", "manage" [outside], SaveSkillInput => SkillMetadata,
        "Create or replace SKILL.md through the existing bundle writer. Scope defaults to global.";
    EditSkillFiles = "edit_skill_files", "manage" [outside], EditSkillFilesInput => SkillBundle,
        "Atomically edit a skill bundle against base revision (null to create). Stage large files first.";
    StageSkillUpload = "stage_skill_upload", "manage" [outside], StageSkillUploadInput => SkillUpload,
        "Stage base64 file/archive bytes (maximum 5 MiB) for import or edit_skill_files. Returns a private upload id expiring after one hour. Raw HTTP uploads are an equivalent transport.";
    ImportSkill = "import_skill", "manage" [outside], ImportSkillInput => PluginOperationStarted,
        "Import a skill from a staged archive or an already authorized plugin instance. Multiple folders return bounded candidates without writing. Returns an operation id; poll get_plugin_operation.";
    DeleteSkill = "delete_skill", "manage" [outside], SkillInput => DeleteSkillOutput,
        "Delete a skill and forget its source.";
    ExportSkillArchive = "export_skill_archive", "read" [outside], ExportSkillArchiveInput => SkillArchiveChunk,
        "Export one base64 ZIP chunk (512 KiB decoded). Repeat with the returned revision and offset plus decoded bytes until size is reached.";
    GetSkillSourceStatus = "get_skill_source_status", "manage" [outside], SkillInput => PluginOperationStarted,
        "Compare an imported skill's source with its latest version through an already authorized plugin instance. Returns an operation id; poll get_plugin_operation.";
    UpdateSkillSource = "update_skill_source", "manage" [outside], UpdateSkillSourceInput => PluginOperationStarted,
        "Replace an imported skill from the chosen source version against its current base revision. Returns an operation id; poll get_plugin_operation.";
    ForgetSkillSource = "forget_skill_source", "manage" [outside], SkillInput => ForgetSkillSourceOutput,
        "Forget a skill's source while retaining its files.";
}

fn output<T: DeserializeOwned + Serialize>(value: Value) -> Result<Value> {
    let typed: T = serde_json::from_value(value)?;
    Ok(serde_json::to_value(typed)?)
}

impl ResourceOperation {
    fn deferred(&self) -> bool {
        matches!(
            self.id,
            ResourceOperationId::ImportProject
                | ResourceOperationId::ListSourceProjects
                | ResourceOperationId::ImportSkill
                | ResourceOperationId::GetSkillSourceStatus
                | ResourceOperationId::UpdateSkillSource
        )
    }

    fn annotations(&self) -> Value {
        serde_json::json!({
            "readOnlyHint": self.scope == "read" || matches!(self.id, ResourceOperationId::GetSkillSourceStatus | ResourceOperationId::ListSourceProjects),
            "destructiveHint": matches!(self.id, ResourceOperationId::DeleteSkill | ResourceOperationId::UpdateSkillSource | ResourceOperationId::EditSkillFiles | ResourceOperationId::SaveSkill | ResourceOperationId::ForgetSkillSource),
            "openWorldHint": true,
        })
    }

    pub(crate) fn invoke<'a>(
        &'a self,
        s: &'a Arc<Service>,
        input: Value,
        context: ResumeContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send + 'a>> {
        // Keep the large source-download future off the callers' stacks. API
        // dispatch and MCP both compose several domains in the same future.
        Box::pin(self.invoke_inner(s, input, context))
    }

    async fn invoke_inner(
        &self,
        s: &Arc<Service>,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        use crate::conversation_writers::EntryWriter;
        use crate::plugins::operations::Audience;
        let audience = match &context {
            ResumeContext::Human(_) => Audience::Owner,
            ResumeContext::Public(..) => Audience::Public,
            ResumeContext::Installation(bearer) => Audience::from_bearer(Some(bearer), false),
        };
        let reader = match &context {
            ResumeContext::Installation(bearer) => Some(bearer.clone()),
            _ => None,
        };
        let writer = if let Some(bearer) = &reader
            && matches!(
                self.id,
                ResourceOperationId::SaveSkill
                    | ResourceOperationId::EditSkillFiles
                    | ResourceOperationId::ImportSkill
                    | ResourceOperationId::UpdateSkillSource
            ) {
            let run = crate::installation_mcp::authorize(s, bearer).await?;
            let chat = crate::validation::text(&run, "chatId").to_owned();
            let origin = chat.clone();
            if s.store
                .read(move |db| crate::agent_administration::from_administrator(db, &origin))
                .await?
            {
                EntryWriter::AdministeringAgent
            } else {
                EntryWriter::SkillWriter(chat)
            }
        } else {
            EntryWriter::of_context(&context)
        };
        let mut authority = Authority::new(s, context, self.scope, self.deferred()).await?;
        if self.deferred() {
            let result_authority = authority.retain_result_authority();
            let service = s.clone();
            let operation = resource_operation(self.name).unwrap();
            return s.plugins.operations.start_with_result_authority(
                s.clone(),
                audience,
                result_authority,
                async move {
                    let result =
                        Box::pin(operation.execute(&service, input, authority, writer, reader))
                            .await?;
                    Ok(match operation.id {
                        ResourceOperationId::ImportProject => PluginOperationResult::Project {
                            project: Box::new(serde_json::from_value(result)?),
                        },
                        ResourceOperationId::ListSourceProjects => {
                            PluginOperationResult::SourceProjects {
                                page: Box::new(serde_json::from_value(result)?),
                            }
                        }
                        ResourceOperationId::ImportSkill => PluginOperationResult::SkillImport {
                            imported: Box::new(serde_json::from_value(result)?),
                        },
                        ResourceOperationId::GetSkillSourceStatus => {
                            PluginOperationResult::SkillSource {
                                status: Box::new(serde_json::from_value(result)?),
                            }
                        }
                        ResourceOperationId::UpdateSkillSource => {
                            PluginOperationResult::SkillBundle {
                                bundle: Box::new(serde_json::from_value(result)?),
                            }
                        }
                        ResourceOperationId::ListSkills
                        | ResourceOperationId::ReadSkill
                        | ResourceOperationId::SaveSkill
                        | ResourceOperationId::EditSkillFiles
                        | ResourceOperationId::StageSkillUpload
                        | ResourceOperationId::DeleteSkill
                        | ResourceOperationId::ExportSkillArchive
                        | ResourceOperationId::ForgetSkillSource => {
                            unreachable!("only deferred operations start a job")
                        }
                    })
                },
            );
        }
        self.execute(s, input, authority, writer, reader).await
    }

    async fn execute(
        &self,
        s: &Arc<Service>,
        input: Value,
        mut authority: Authority,
        writer: crate::conversation_writers::EntryWriter,
        reader: Option<String>,
    ) -> Result<Value> {
        let result = match self.id {
            ResourceOperationId::ImportProject => {
                let input: ImportProjectInput = decode(input)?;
                return crate::plugins::projects::import(s, &input, authority).await;
            }
            ResourceOperationId::ListSourceProjects => {
                let input: ListSourceProjectsInput = decode(input)?;
                return output::<PluginProjectPage>(
                    crate::plugins::projects::list(s, &input, authority).await?,
                );
            }
            ResourceOperationId::ListSkills => {
                let input: ListSkillsInput = decode(input)?;
                let mut items = Vec::new();
                if input.scope.as_deref().is_none_or(|scope| scope == "global") {
                    items.extend(
                        list_skills(
                            s,
                            "global",
                            reader.as_deref(),
                            &Catalog::open(s, None).await?,
                            false,
                        )
                        .await?,
                    );
                }
                let projects = match input.scope.as_deref() {
                    None => s.store.projects().await?,
                    Some("global") => Vec::new(),
                    Some(scope) => vec![s.get_project(scope).await?],
                };
                let unscoped = input.scope.is_none();
                // Resolve independent projects concurrently so a remote outage
                // costs one bounded wait during workspace startup.
                let catalogs =
                    futures_util::future::join_all(projects.iter().map(|project| async move {
                        let open = Catalog::open(s, Some(project));
                        if unscoped {
                            return Ok(tokio::time::timeout(
                                std::time::Duration::from_secs(5),
                                open,
                            )
                            .await
                            .ok()
                            .and_then(Result::ok));
                        }
                        open.await.map(Some)
                    }))
                    .await;
                let mut proofs = Vec::new();
                for (project, catalog) in projects.iter().zip(catalogs) {
                    let scope = project.id.to_string();
                    let Some(catalog) = catalog? else {
                        items.push(skills::repository::unavailable(&scope));
                        continue;
                    };
                    if let Some(proof) = catalog.authority() {
                        proofs.push(proof);
                    }
                    items.extend(
                        list_skills(s, &scope, reader.as_deref(), &catalog, unscoped).await?,
                    );
                }
                sources::attach(s, &mut items).await?;
                s.attach_skill_usage(&mut items).await?;
                for proof in proofs {
                    proof.recheck(s).await?;
                }
                authority.recheck(s).await?;
                return output::<Vec<Skill>>(items.into());
            }
            ResourceOperationId::StageSkillUpload => {
                use base64::Engine;
                let input: StageSkillUploadInput = decode(input)?;
                if input.content.len() > skills::bundle::UPLOAD_BYTES.div_ceil(3) * 4 {
                    return Err(Error::too_large("Uploads are limited to 5 MiB."));
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&input.content)
                    .map_err(|_| Error::bad("Invalid base64 content."))?;
                return stage_resource_upload(s, &bytes, authority).await;
            }
            ResourceOperationId::ImportSkill => {
                let command: ImportSkillInput = decode(input)?;
                let scope = match &command {
                    ImportSkillInput::Archive { scope, .. }
                    | ImportSkillInput::Plugin { scope, .. } => scope.clone(),
                };
                let project = authority.project(s, &scope).await?;
                let result = match &command {
                    ImportSkillInput::Archive { upload, path, .. } => {
                        authority.recheck(s).await?;
                        let service = s.clone();
                        let intent_scope = scope.clone();
                        let intent_writer = writer.clone();
                        let intent_project = project.clone();
                        s.skills
                            .import_archive(
                                &scope,
                                upload,
                                path.as_deref(),
                                project.as_deref(),
                                move |name| {
                                    let service = service.clone();
                                    let scope = intent_scope.clone();
                                    let writer = intent_writer.clone();
                                    let project = intent_project.clone();
                                    async move {
                                        crate::conversation_writers::record_skill_intent(
                                            &service,
                                            &scope,
                                            &name,
                                            project.as_deref(),
                                            &writer,
                                        )
                                        .await
                                    }
                                },
                                crate::conversation_writers::record_skill_publication(
                                    authority.publication(s),
                                    &scope,
                                    &writer,
                                ),
                            )
                            .await?
                    }
                    ImportSkillInput::Plugin { .. } => {
                        sources::import(s, &scope, &command, project.as_deref(), authority, &writer)
                            .await?
                    }
                };
                if let Some(name) = result["imported"]["name"].as_str() {
                    s.store
                        .audit("skill.saved", json!({"scope": scope, "name": name}))
                        .await?;
                }
                return output::<SkillImport>(result);
            }
            ResourceOperationId::ReadSkill => {
                let input: ReadSkillInput = decode(input)?;
                skills::name(&input.name)?;
                let catalog = authority.catalog(s, &input.scope).await?;
                let project = &catalog.project;
                let (result, revision) = if let Some(path) = input.path {
                    let (content, revision) = if reader.is_some() {
                        catalog
                            .skills
                            .read_with_revision(&input.name, &path, project.as_deref())
                            .await?
                    } else {
                        (
                            catalog
                                .skills
                                .read(&input.name, &path, project.as_deref())
                                .await?,
                            String::new(),
                        )
                    };
                    (output::<SkillFileContent>(content)?, revision)
                } else {
                    let mut bundle = catalog
                        .skills
                        .bundle(&input.scope, &input.name, project.as_deref())
                        .await?;
                    let revision = text(&bundle, "revision").to_owned();
                    if !catalog.tracked() {
                        sources::source(s, &input.scope, &input.name, &mut bundle).await?;
                    }
                    (output::<SkillBundle>(bundle)?, revision)
                };
                authority.recheck(s).await?;
                if let Some(reader) = &reader {
                    crate::conversation_writers::record_skill_read(
                        s,
                        reader,
                        &input.scope,
                        &input.name,
                        &revision,
                        &catalog,
                    )
                    .await?;
                }
                if let Some(proof) = catalog.authority() {
                    proof.recheck(s).await?;
                }
                return Ok(result);
            }
            ResourceOperationId::SaveSkill => {
                let input: SaveSkillInput = decode(input)?;
                let project = authority.project(s, &input.scope).await?;
                crate::conversation_writers::record_skill_intent(
                    s,
                    &input.scope,
                    &input.name,
                    project.as_deref(),
                    &writer,
                )
                .await?;
                authority.recheck(s).await?;
                let saved = s
                    .skills
                    .save_authorized(
                        &input.name,
                        &input.content,
                        project.as_deref(),
                        Some(crate::conversation_writers::record_skill_publication(
                            authority.publication(s),
                            &input.scope,
                            &writer,
                        )),
                    )
                    .await?;
                s.store
                    .audit(
                        "skill.saved",
                        json!({"scope": input.scope, "name": input.name}),
                    )
                    .await?;

                return output::<SkillMetadata>(saved);
            }
            ResourceOperationId::EditSkillFiles => {
                let input: EditSkillFilesInput = decode(input)?;
                let project = authority.project(s, &input.scope).await?;
                let (changes, uploads) = s.skills.changes(input.changes).await?;
                crate::conversation_writers::record_skill_intent(
                    s,
                    &input.scope,
                    &input.name,
                    project.as_deref(),
                    &writer,
                )
                .await?;
                authority.recheck(s).await?;
                let saved = s
                    .skills
                    .apply_authorized(
                        &input.name,
                        input.base.as_deref(),
                        &changes,
                        project.as_deref(),
                        Some(crate::conversation_writers::record_skill_publication(
                            authority.publication(s),
                            &input.scope,
                            &writer,
                        )),
                    )
                    .await?;
                s.skills.discard(&uploads).await;
                s.store
                    .audit(
                        "skill.saved",
                        json!({"scope": input.scope, "name": input.name}),
                    )
                    .await?;
                let mut bundle = skills::bundle_response(&input.scope, &input.name, &saved);
                sources::source(s, &input.scope, &input.name, &mut bundle).await?;
                return output::<SkillBundle>(bundle);
            }
            ResourceOperationId::ExportSkillArchive => {
                let input: ExportSkillArchiveInput = decode(input)?;
                if input.offset > u64::from(u32::MAX) {
                    return Err(Error::bad("offset: too large"));
                }
                let catalog = authority.catalog(s, &input.scope).await?;
                let project = &catalog.project;
                let result = catalog
                    .skills
                    .archive(
                        &input.name,
                        input.revision.as_deref().filter(|r| !r.is_empty()),
                        input.offset,
                        project.as_deref(),
                    )
                    .await?;
                authority.recheck(s).await?;
                if let Some(reader) = &reader {
                    crate::conversation_writers::record_skill_read(
                        s,
                        reader,
                        &input.scope,
                        &input.name,
                        text(&result, "revision"),
                        &catalog,
                    )
                    .await?;
                }
                if let Some(proof) = catalog.authority() {
                    proof.recheck(s).await?;
                }
                return output::<SkillArchiveChunk>(result);
            }
            ResourceOperationId::UpdateSkillSource => {
                let input: UpdateSkillSourceInput = decode(input)?;
                let project = authority.project(s, &input.scope).await?;
                crate::conversation_writers::record_skill_intent(
                    s,
                    &input.scope,
                    &input.name,
                    project.as_deref(),
                    &writer,
                )
                .await?;
                let bundle = sources::update(
                    s,
                    &input.scope,
                    &input.name,
                    &input,
                    project.as_deref(),
                    authority,
                    &writer,
                )
                .await?;

                return output::<SkillBundle>(bundle);
            }
            ResourceOperationId::GetSkillSourceStatus
            | ResourceOperationId::ForgetSkillSource
            | ResourceOperationId::DeleteSkill => {
                let input: SkillInput = decode(input)?;
                skills::name(&input.name)?;
                let project = authority.project(s, &input.scope).await?;
                match self.id {
                    ResourceOperationId::GetSkillSourceStatus => {
                        let result = sources::status(
                            s,
                            &input.scope,
                            &input.name,
                            project.as_deref(),
                            authority.clone(),
                        )
                        .await?;
                        authority.recheck(s).await?;
                        return Ok(serde_json::to_value(result)?);
                    }
                    ResourceOperationId::ForgetSkillSource => {
                        sources::forget(s, &input.scope, &input.name, authority).await?;
                        serde_json::to_value(ForgetSkillSourceOutput { detached: true })?
                    }
                    ResourceOperationId::DeleteSkill => {
                        authority.recheck(s).await?;
                        crate::conversation_writers::record_skill_intent(
                            s,
                            &input.scope,
                            &input.name,
                            project.as_deref(),
                            &writer,
                        )
                        .await?;
                        skills::lifecycle::remove(
                            s,
                            &input.scope,
                            &input.name,
                            project.as_deref(),
                            authority,
                        )
                        .await?;
                        serde_json::to_value(DeleteSkillOutput { deleted: true })?
                    }
                    _ => unreachable!(),
                }
            }
        };
        Ok(result)
    }
}

/// Raw HTTP and base64 tool uploads share staging and final authorization.
pub(crate) async fn stage_resource_upload(
    s: &Service,
    bytes: &[u8],
    authority: Authority,
) -> Result<Value> {
    let result = s.skills.stage(bytes).await?;
    if let Err(error) = authority.recheck(s).await {
        s.skills
            .discard(&[crate::validation::text(&result, "id").to_owned()])
            .await;
        return Err(error);
    }
    output::<SkillUpload>(result)
}

/// Capture skill listing revisions under the same read lock as their contents.
async fn list_skills(
    s: &Service,
    scope: &str,
    reader: Option<&str>,
    catalog: &Catalog,
    unscoped: bool,
) -> Result<Vec<Value>> {
    let project = catalog.project.as_deref();
    if catalog.tracked() {
        let items = match catalog.list(scope).await {
            Ok(items) => items,
            Err(_) if unscoped => return Ok(vec![skills::repository::unavailable(scope)]),
            Err(error) => return Err(error),
        };
        if let Some(reader) = reader {
            for skill in &items {
                crate::conversation_writers::record_skill_read(
                    s,
                    reader,
                    scope,
                    text(skill, "name"),
                    "",
                    catalog,
                )
                .await?;
            }
        }
        return Ok(items);
    }
    let Some(reader) = reader else {
        return s.skills.list(scope, project).await;
    };
    let mut result = Vec::new();
    for (skill, revision) in s.skills.list_with_revisions(scope, project).await? {
        let revision = if skill["valid"] == true {
            revision.as_str()
        } else {
            ""
        };
        crate::conversation_writers::record_skill_read(
            s,
            reader,
            scope,
            text(&skill, "name"),
            revision,
            catalog,
        )
        .await?;
        result.push(skill);
    }
    Ok(result)
}
