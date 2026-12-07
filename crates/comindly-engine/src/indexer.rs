//! Index jobs run in a child `comindly index-job`, so the memory a run takes goes back when it ends.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::context::{Cancelled, IndexContext, Settings};
use crate::events::{Event, EventSink, Kind, Level};

/// The hidden subcommand a server starts for each index job.
pub const COMMAND: &str = "index-job";

/// What the child indexes, sent on its stdin so no secret shows in its arguments or environment.
#[derive(Serialize, Deserialize)]
pub struct Spec {
    pub root: String,
    pub repos: Vec<crate::config::RepoEntry>,
    pub llm: bool,
    pub llm_key: Option<String>,
    /// Stored git tokens by host.
    pub git: BTreeMap<String, String>,
    /// LLM tasks to write again from scratch.
    #[serde(default)]
    pub rewrite: Vec<crate::prompts::Task>,
    /// Folders to index as they are, instead of `repos` at their default branches.
    #[serde(default)]
    pub paths: Vec<String>,
    /// The LLM steps to run; none: the team settings decide.
    #[serde(default)]
    pub steps: Vec<crate::prompts::Task>,
    /// Only remove old index versions; index nothing.
    #[serde(default)]
    pub tidy: bool,
}

/// Run `spec` in a child process, its events going to `job`; cancelling `job` stops it.
pub async fn run(spec: &Spec, job: Arc<crate::jobs::Running>) -> Result<()> {
    let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
    cmd.arg(COMMAND)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    // The child's temporary files, which libraries leave behind when it exits, go with the job.
    let scratch = Scratch::new()?;
    for var in ["TMPDIR", "TMP", "TEMP"] {
        cmd.env(var, &scratch.0);
    }
    let mut child = cmd.spawn().context("start the indexer")?;
    let pid = child.id();
    // Kept open until the end: the child stops when it closes.
    let mut stdin = child.stdin.take().context("indexer stdin")?;
    stdin.write_all(&serde_json::to_vec(spec)?).await?;
    stdin.write_all(b"\n").await?;
    let out = child.stdout.take().context("indexer stdout")?;
    let err = child.stderr.take().context("indexer stderr")?;
    let events = async {
        let mut failure = None;
        let mut lines = BufReader::new(out).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            match serde_json::from_str::<Event>(&l) {
                Ok(e) => {
                    if e.level == Level::Error {
                        failure = Some(e.message.clone());
                    }
                    job.emit(e);
                }
                Err(_) if !l.trim().is_empty() => job.emit(Event::new(Level::Info, Kind::Note, l)),
                Err(_) => {}
            }
        }
        failure
    };
    let logs = async {
        let mut lines = BufReader::new(err).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            crate::telemetry::write(&l);
        }
    };
    let exit = async {
        tokio::select! {
            s = child.wait() => s,
            _ = job.cancel.cancelled() => {
                signal(pid, Signal::Term);
                match tokio::time::timeout(std::time::Duration::from_secs(60), child.wait()).await {
                    Ok(s) => s,
                    Err(_) => {
                        signal(pid, Signal::Kill);
                        child.wait().await
                    }
                }
            }
        }
    };
    let (failure, (), status) = tokio::join!(events, logs, exit);
    drop(stdin);
    let status = status.context("wait for the indexer")?;
    if status.success() {
        return Ok(());
    }
    if job.cancel.is_cancelled() {
        return Err(Cancelled.into());
    }
    Err(anyhow::anyhow!(failure.unwrap_or_else(|| stopped(&status))))
}

/// A folder for one job's temporary files, removed when dropped.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("comindly-job-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).context("make the indexer's temporary folder")?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stopped(status: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    if std::os::unix::process::ExitStatusExt::signal(status) == Some(9) {
        return "the indexer was killed, most likely for running out of memory".into();
    }
    format!("the indexer stopped ({status})")
}

enum Signal {
    Term,
    Kill,
}

/// Ask the child to stop between steps, or kill its whole group, git and SCIP indexers included.
fn signal(pid: Option<u32>, sig: Signal) {
    #[cfg(unix)]
    if let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()) {
        let (to, sig) = match sig {
            Signal::Term => (pid, libc::SIGTERM),
            Signal::Kill => (-pid, libc::SIGKILL),
        };
        // SAFETY: kill(2) only sends a signal; a negative pid addresses the group.
        unsafe {
            libc::kill(to, sig);
        }
    }
    #[cfg(not(unix))]
    let _ = (pid, sig);
}

/// Events as JSON lines on stdout, for the server that started this process.
/// Events as JSON lines on stdout, with each step's peak memory noted when the step ends.
struct Stdout {
    peak: Option<crate::memory::Peak>,
    step: std::sync::Mutex<Option<String>>,
}

impl Stdout {
    fn new() -> Self {
        Stdout {
            peak: crate::memory::Peak::sample(std::time::Duration::from_millis(250)),
            step: Default::default(),
        }
    }

    fn write(e: &Event) {
        use std::io::Write;
        if let Ok(line) = serde_json::to_string(e) {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }

    /// Note the peak memory of the step in progress, and make `next` the one in progress.
    fn end_step(&self, next: Option<String>) {
        let Ok(mut step) = self.step.lock() else {
            return;
        };
        let ended = std::mem::replace(&mut *step, next);
        if let (Some(name), Some(peak)) = (ended, &self.peak) {
            let mut e = Event::new(
                Level::Info,
                Kind::Note,
                format!(
                    "memory: {name} peaked at {}",
                    crate::memory::human(peak.take())
                ),
            );
            e.step = Some(name);
            Stdout::write(&e);
        }
    }
}

impl EventSink for Stdout {
    fn emit(&self, e: Event) {
        if e.kind == Kind::Step {
            self.end_step(Some(e.message.clone()));
        }
        Stdout::write(&e);
    }
}

/// The child's side: read the job from stdin, index, and report on stdout.
pub fn child() -> Result<()> {
    crate::rt::shared().block_on(async {
        let mut stdin = BufReader::new(tokio::io::stdin());
        let mut line = String::new();
        stdin.read_line(&mut line).await?;
        let spec: Spec = serde_json::from_str(&line).context("read the index job")?;
        let team = crate::team::load(&spec.root)
            .await
            .map(|t| t.settings)
            .unwrap_or_default();
        let mut settings = Settings::resolve(&team, crate::config::env);
        settings.rewrite = spec.rewrite.iter().copied().collect();
        if !spec.llm {
            settings.enrich = false;
            settings.flows = false;
            settings.guide = false;
        } else if !spec.steps.is_empty() {
            use crate::prompts::Task;
            settings.enrich = spec.steps.contains(&Task::Summary);
            settings.flows = spec.steps.contains(&Task::Flow);
            settings.guide = spec.steps.contains(&Task::Guide);
        }
        let client = if settings.enrich || settings.flows || settings.guide {
            crate::llm::LlmClient::new(
                settings.llm_base_url.as_deref(),
                &settings.llm_model,
                spec.llm_key.as_deref(),
            )
            .ok()
            .map(|c| c.with_models(settings.task_models.clone()))
        } else {
            None
        };
        let scip = settings.scip;
        let git = spec.git;
        let creds = move |host: &str| {
            git.get(&host.to_lowercase())
                .cloned()
                .or_else(|| crate::config::env_token(host))
        };
        let out = Arc::new(Stdout::new());
        let ctx = IndexContext::new(
            spec.root,
            settings,
            out.clone(),
            crate::config::cache_dir(),
        )
        .with_llm(client)
        .with_git(Arc::new(creds));
        let cancel = ctx.cancel.clone();
        tokio::spawn(async move {
            let mut rest = Vec::new();
            #[cfg(unix)]
            {
                use tokio::signal::unix::{signal, SignalKind};
                let mut term = signal(SignalKind::terminate()).ok();
                tokio::select! {
                    _ = async { match term.as_mut() { Some(t) => { t.recv().await; } None => std::future::pending().await } } => {}
                    _ = stdin.read_to_end(&mut rest) => {}
                }
            }
            #[cfg(not(unix))]
            let _ = stdin.read_to_end(&mut rest).await;
            cancel.cancel();
        });
        let run = async {
            if spec.tidy {
                return crate::pipeline::tidy_index(&ctx).await;
            }
            let sources = if spec.paths.is_empty() {
                crate::pipeline::checkout(&ctx, &crate::config::expanded(&spec.repos)).await?
            } else {
                spec.paths.iter().map(crate::pipeline::Source::at).collect()
            };
            crate::pipeline::link(&ctx, sources, true, scip)
                .await
                .map(|_| ())
        };
        let result = run.await;
        out.end_step(None);
        match result {
            Ok(_) => Ok(()),
            Err(e) if e.is::<Cancelled>() => {
                ctx.report.warn("Cancelled; what was already saved stays.");
                Err(e)
            }
            Err(e) => {
                ctx.report.error(crate::storage::explain(&format!("{e:#}")));
                Err(e)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_takes_its_temporary_files_with_it() {
        let scratch = Scratch::new().unwrap();
        let dir = scratch.0.clone();
        std::fs::create_dir_all(dir.join(".tmpLeft")).unwrap();
        std::fs::write(dir.join(".tmpLeft/shuffle_data.spill"), b"x").unwrap();
        drop(scratch);
        assert!(!dir.exists());
    }
}
