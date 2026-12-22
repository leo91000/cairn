//! agy persists ACP forks. A second process forks (or reopens) a private
//! snapshot with all tools refused. Neither database survives the question.
use super::{
    hook::Mode,
    turn::{
        Group, ProviderDiagnostic, apply_acp_stderr, drain_provider_stderr, emit, launch, read_line,
    },
};
use crate::{
    config::Config,
    error::{Error, Result},
    skills::private_dir,
    validation::text,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, io::BufReader, sync::mpsc, task::JoinHandle};

const TIMEOUT: Duration = Duration::from_secs(600);

pub(super) struct Sides {
    config: Config,
    home: PathBuf,
    plan: Value,
    events: mpsc::Sender<Value>,
    running: HashMap<String, JoinHandle<()>>,
    results: (mpsc::Sender<Answer>, mpsc::Receiver<Answer>),
}

/// A side question's identifier and its answer.
type Answer = (String, Result<String>);

impl Sides {
    pub fn new(config: &Config, home: &Path, plan: &Value, events: mpsc::Sender<Value>) -> Self {
        Self {
            config: config.clone(),
            home: home.to_owned(),
            plan: plan.clone(),
            events,
            running: HashMap::new(),
            results: mpsc::channel(16),
        }
    }

    pub fn ask(&mut self, side: &Value, conversation: &str) {
        let id = text(side, "id").to_owned();
        if id.is_empty() || self.running.contains_key(&id) {
            return;
        }
        let question = text(side, "text").to_owned();
        let mut task = Task {
            config: self.config.clone(),
            home: self.home.clone(),
            plan: self.plan.clone(),
            conversation: conversation.to_owned(),
            id: id.clone(),
        };
        let results = self.results.0.clone();
        let handle = tokio::spawn(async move {
            let answer = tokio::time::timeout(TIMEOUT, task.answer(&question))
                .await
                .unwrap_or_else(|_| Err(Error::gateway_timeout("The side question timed out.")));
            let _ = results.send((task.id, answer)).await;
        });
        self.running.insert(id, handle);
    }

    pub fn withdraw(&mut self, id: &str) {
        if let Some(handle) = self.running.remove(id) {
            handle.abort();
        }
    }

    pub fn has_answers(&self) -> bool {
        !self.results.1.is_empty()
    }

    /// Publishes the side answers that finished.
    pub async fn settle(&mut self) -> Result<()> {
        while let Ok((id, answer)) = self.results.1.try_recv() {
            if self.running.remove(&id).is_none() {
                continue;
            }
            self.publish(&id, answer).await?;
        }
        Ok(())
    }

    async fn publish(&self, id: &str, answer: Result<String>) -> Result<()> {
        match answer {
            Ok(answer) if crate::chats::side_questions::answer_fits(&answer) => {
                emit(
                    &self.events,
                    json!({ "type": "chat.side.answered", "sideQuestionId": id, "text": answer }),
                )
                .await
            }
            Ok(_) => {
                self.failed(id, "The side answer exceeded the size limit.")
                    .await
            }
            Err(error) => self.failed(id, &error.message).await,
        }
    }

    async fn failed(&self, id: &str, error: &str) -> Result<()> {
        let error = if crate::chats::side_questions::error_fits(error) {
            error
        } else {
            "The side question error exceeded the size limit."
        };
        emit(
            &self.events,
            json!({ "type": "chat.side.failed", "sideQuestionId": id, "error": error }),
        )
        .await
    }

    /// The reply ended: questions still being answered can be asked again later.
    pub async fn expire(&mut self) -> Result<()> {
        self.settle().await?;
        emit(&self.events, json!({ "type": "chat.side.closed" })).await?;
        for id in self.running.keys().cloned().collect::<Vec<_>>() {
            self.withdraw(&id);
            self.failed(&id, crate::chats::side_questions::EXPIRED)
                .await?;
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        for id in self.running.keys().cloned().collect::<Vec<_>>() {
            self.withdraw(&id);
        }
    }
}

impl Drop for Sides {
    /// A cancelled turn drops its side questions: their `agy` processes and the
    /// private copies holding credentials go with it.
    fn drop(&mut self) {
        for (_, handle) in self.running.drain() {
            handle.abort();
        }
        let _ = std::fs::remove_dir_all(self.home.join(SIDE_QUESTIONS));
    }
}

pub(crate) const SIDE_QUESTIONS: &str = "side-questions";

struct Task {
    config: Config,
    home: PathBuf,
    plan: Value,
    conversation: String,
    id: String,
}

/// A consistent copy of the conversation database, even while `agy` writes to it.
pub(super) fn copy_conversation(from: &Path, to: &Path) -> Result<()> {
    let source = rusqlite::Connection::open_with_flags(
        from,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| Error::conflict("The conversation is not saved yet. Ask again shortly."))?;
    source
        .execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .map_err(|_| Error::conflict("The conversation is busy. Ask again shortly."))?;
    Ok(())
}

impl Task {
    async fn answer(&mut self, question: &str) -> Result<String> {
        if crate::validation::uuid(&self.conversation).is_err() {
            return Err(Error::conflict(
                "The agent is still starting. Ask again in a moment.",
            ));
        }
        if let Some(path) = super::repository_commands(Path::new(text(&self.plan, "cwd"))) {
            return Err(super::repository_commands_refusal(&path));
        }
        // Current credentials: the launch's access token may have expired while the
        // running turn made no model call.
        let (_, credentials) = super::turn::credentials(&self.config).await?;
        let parent = self.home.join(SIDE_QUESTIONS);
        if super::turn::redirected(&self.home, &parent) {
            return Err(Error::conflict(
                "Antigravity's side question directory is unsafe.",
            ));
        }
        let conversations = super::turn::checked_conversations(&self.home).await?;
        // The guard also removes an interrupted question's credentials and fork.
        private_dir(&parent).await?;
        let temporary = tempfile::TempDir::new_in(parent)?;
        let home = temporary.path();

        // Do not load workspace customizations or the running agent's
        // settings. The source history alone comes from the main HOME.
        let cwd = home.join("workspace");
        private_dir(&cwd).await?;
        if let Some(path) = super::repository_commands(&cwd) {
            return Err(super::repository_commands_refusal(&path));
        }
        self.plan["cwd"] = json!(cwd);
        let database = format!("{}.db", self.conversation);
        let from = conversations.join(&database);
        let to = home
            .join(".gemini/antigravity-cli/conversations")
            .join(database);
        private_dir(to.parent().unwrap()).await?;
        tokio::task::spawn_blocking(move || copy_conversation(&from, &to))
            .await
            .map_err(Error::internal)??;
        super::prepare_native_home(&self.config, home, Some(&credentials)).await?;
        let (mut child, launched) = launch(
            &self.config,
            home,
            &self.plan,
            &credentials,
            Mode::Side,
            &self.conversation,
            false,
        )
        .await?;
        let use_acp = launched.acp;
        let mut group = Group::of(&child);
        // An undrained stderr pipe would block `agy` once it fills.
        let stderr = child.stderr.take().unwrap();
        let (error_tx, mut errors) = mpsc::channel(8);
        let worker_stderr = Arc::new(super::acp::WorkerStderr::default());
        let drain = if use_acp {
            tokio::spawn(drain_provider_stderr(
                stderr,
                Some(worker_stderr.clone()),
                error_tx,
                None,
            ))
        } else {
            tokio::spawn(async move {
                let mut stderr = stderr;
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            })
        };
        let prompt = format!(
            "Side question about this conversation. Answer briefly from the conversation so far. Tools are unavailable, and neither the question nor the answer is added to the conversation.\n\n{question}"
        );
        let outcome = if use_acp {
            self.acp_answer(
                &mut child,
                &credentials,
                &prompt,
                worker_stderr,
                &mut errors,
            )
            .await
        } else {
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            headless_answer(stdin, stdout, &prompt).await
        };
        group.stop();
        let _ = child.wait().await;
        drain.abort();
        temporary.close()?;
        outcome
    }

    async fn acp_answer(
        &self,
        child: &mut tokio::process::Child,
        credentials: &Value,
        prompt: &str,
        stderr: Arc<super::acp::WorkerStderr>,
        errors: &mut mpsc::Receiver<ProviderDiagnostic>,
    ) -> Result<String> {
        let mut session = super::acp::Session::open(
            child,
            &self.plan,
            credentials,
            Mode::Side,
            &self.conversation,
            stderr,
        )
        .await?;
        let prepared = session
            .prepare_prompt(prompt, &Value::Null, Path::new(""))
            .await?;
        while errors.try_recv().is_ok() {}
        session.dispatch(prepared).await?;
        while let Some(message) = session.receive().await? {
            for event in session.events(message).await? {
                if let super::acp::Event::Result { mut result, .. } = event {
                    apply_acp_stderr(&mut result, errors).await;
                    return side_answer(&result);
                }
            }
        }
        side_answer(&Value::Null)
    }
}

async fn headless_answer(
    mut stdin: tokio::process::ChildStdin,
    stdout: tokio::process::ChildStdout,
    prompt: &str,
) -> Result<String> {
    let message = json!({
        "event": "user",
        "message": { "content": prompt },
    });
    let mut line = serde_json::to_vec(&message)?;
    line.push(b'\n');
    stdin.write_all(&line).await?;
    drop(stdin);
    let mut stdout = BufReader::new(stdout);
    while let Some(line) = read_line(&mut stdout).await? {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if event["event"] == "result" {
            return side_answer(&event["result"]);
        }
    }
    side_answer(&Value::Null)
}

fn side_answer(result: &Value) -> Result<String> {
    let answer = text(result, "response").trim();
    if result["status"] == "SUCCESS" && !answer.is_empty() {
        return Ok(answer.into());
    }
    Err(Error::bad_gateway(
        "Antigravity could not answer this side question.",
    ))
}
