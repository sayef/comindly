//! Repositories from the UI: the list `comindly link` indexes, scanning a folder, cloning, and an
//! indexing job whose output the page follows.

use std::path::Path;
use std::sync::Arc;

use anyhow::Context as _;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;

use super::{bad as fail, Cur, Reply, Shared};

use crate::api;
use crate::config::RepoEntry;
use crate::events::{Event, EventSink, Kind, Level};
use crate::jobs::Status;
use crate::worktree;

fn absolute(p: &str) -> String {
    let p = crate::config::expand_tilde(p.trim());
    std::fs::canonicalize(&p)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or(p)
}

pub(super) async fn list(State(app): State<Shared>, Cur(s): Cur) -> Json<api::Repos> {
    let repos = app.repos();
    let indexed: std::collections::HashMap<String, usize> =
        s.data.graph.repos().into_iter().collect();
    let meta = match super::graph_uri(&s) {
        Some(u) => crate::index::read_indexed_repos(&u)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let commits: std::collections::HashMap<String, String> = meta
        .iter()
        .map(|r| (r.name.clone(), r.commit.clone()))
        .collect();
    let branches: std::collections::HashMap<String, String> = meta
        .iter()
        .filter_map(|r| Some((r.name.clone(), r.branch.clone()?)))
        .collect();
    let symbols = indexed.clone();
    let listed = repos.clone();
    let rows = tokio::task::spawn_blocking(move || {
        listed
            .iter()
            .map(|r| {
                let p = Path::new(&r.path);
                let name = worktree::name(p);
                api::RepoRow {
                    path: r.path.clone(),
                    exists: p.join(".git").exists(),
                    branch: worktree::default_branch(p)
                        .ok()
                        .or_else(|| branches.get(&name).cloned()),
                    managed: r.remote.is_some(),
                    cloned: p.exists(),
                    your_branch: worktree::current_branch(p),
                    remote: r
                        .remote
                        .clone()
                        .or_else(|| worktree::remote_url(p))
                        .map(|u| crate::storage::without_userinfo(&u)),
                    symbols: symbols.get(&name).copied(),
                    indexed_commit: commits.get(&name).cloned(),
                    name,
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let listed: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    let mine: Vec<String> = repos
        .iter()
        .filter_map(|r| {
            r.remote
                .clone()
                .or_else(|| worktree::remote_url(Path::new(&r.path)))
        })
        .map(|u| same_repo(&u))
        .collect();
    let team_missing: Vec<String> = app
        .team()
        .repos
        .into_iter()
        .filter(|u| !mine.contains(&same_repo(u)))
        .collect();
    Json(api::Repos {
        repos: rows,
        unlisted: unlisted(&indexed, &meta, &listed),
        team_missing,
        root: s.data.root.clone(),
    })
}

/// Repositories in the index with no folder in your list: name, symbols, commit and remote URL.
fn unlisted(
    indexed: &std::collections::HashMap<String, usize>,
    meta: &[crate::index::IndexedRepo],
    listed: &[String],
) -> Vec<api::UnlistedRepo> {
    let mut names: Vec<&String> = indexed.keys().collect();
    names.sort();
    names
        .into_iter()
        .filter(|n| !listed.contains(n))
        .map(|n| {
            let m = meta.iter().find(|r| &r.name == n);
            api::UnlistedRepo {
                name: n.clone(),
                symbols: indexed.get(n).copied(),
                commit: m.map(|r| r.commit.clone()),
                remote: m
                    .and_then(|r| r.remote.as_deref())
                    .map(crate::storage::without_userinfo),
            }
        })
        .collect()
}

/// Git repositories under a folder, marked when already listed.
pub(super) async fn scan(
    State(app): State<Shared>,
    Json(q): Json<api::ScanRequest>,
) -> Reply<api::Scan> {
    let dir = absolute(&q.dir);
    if !Path::new(&dir).is_dir() {
        return Err(fail(anyhow::anyhow!("{dir} is not a folder")));
    }
    let listed: Vec<String> = app.repos().iter().map(|r| absolute(&r.path)).collect();
    let found = tokio::task::spawn_blocking(move || {
        worktree::scan(Path::new(&dir), q.depth.unwrap_or(2).clamp(1, 4))
            .into_iter()
            .map(|p| {
                let path = p.to_string_lossy().into_owned();
                api::ScanHit {
                    name: worktree::name(&p),
                    listed: listed.contains(&path),
                    remote: worktree::remote_url(&p).map(|u| crate::storage::without_userinfo(&u)),
                    path,
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    Ok(Json(api::Scan { ok: true, found }))
}

/// Add and remove repositories (folders); removed ones lose comindly's worktree, not your folder.
pub(super) async fn change(
    who: super::Member,
    State(app): State<Shared>,
    Json(c): Json<api::RepoChange>,
) -> Reply<api::Done> {
    let mut list = app.repos();
    let by = who.as_ref().map(|w| w.email.clone());
    let named: Vec<String> = c.add.iter().map(|p| worktree::name(Path::new(p))).collect();
    let teams = c.teams.clone();
    let shared = app.clone();
    let run = tokio::task::spawn_blocking(move || {
        for p in &c.add {
            let path = absolute(p);
            anyhow::ensure!(
                Path::new(&path).join(".git").exists(),
                "{path} is not a git repository"
            );
            if !list.iter().any(|r| absolute(&r.path) == path) {
                list.push(RepoEntry { path, remote: None });
            }
        }
        let gone: Vec<String> = c.remove.iter().map(|p| absolute(p)).collect();
        list.retain(|r| {
            let drop = gone.contains(&absolute(&r.path));
            if drop {
                let _ = worktree::remove(&crate::config::cache_dir(), Path::new(&r.path));
            }
            !drop
        });
        app.set_repos(by.as_deref(), &list)?;
        anyhow::Ok(list.len())
    })
    .await;
    let run = match run.map_err(anyhow::Error::from).and_then(|r| r) {
        Ok(n) => label_added(&shared, &who, &named, &teams).await.map(|_| n),
        Err(e) => Err(e),
    };
    match run {
        Ok(n) => {
            let what = if n == 1 { "repository" } else { "repositories" };
            Ok(Json(api::Done::new(format!(
                "saved; {n} {what} in the list"
            ))))
        }
        Err(e) => Err(fail(e)),
    }
}

/// What the loaded index takes, and how long the org map's history is kept.
pub(super) async fn storage(State(app): State<Shared>) -> Reply<api::IndexStorage> {
    let run = async {
        let root = app
            .current
            .read()
            .await
            .data
            .root
            .clone()
            .context("read-only UI")?;
        let graph = format!("{}/_graph", root.trim_end_matches('/'));
        let st = crate::index::storage(&graph).await?;
        let team = crate::team::load(&root)
            .await
            .map(|t| t.settings)
            .unwrap_or_default();
        let history_days = crate::context::Settings::resolve(&team, |_| None).index_history_days;
        anyhow::Ok(api::IndexStorage {
            bytes: st.bytes,
            old_versions: st.old_versions,
            history_days,
        })
    };
    run.await.map(Json).map_err(fail)
}

/// Refuse to write an index a team server runs, unless this is that server: its jobs go to its queue.
async fn run_here(app: &Shared, root: &str) -> anyhow::Result<()> {
    if app.server.is_some() {
        return Ok(());
    }
    match crate::storage::owner(root).await {
        Some(url) => anyhow::bail!(
            "the team server at {url} runs this index; index there so the job joins its queue: \
             `comindly use {url} <name>`, then `comindly link`"
        ),
        None => Ok(()),
    }
}

/// Queue a cleanup of old index versions, a job of its own that waits its turn like indexing;
/// `why` opens its log.
fn cleanup(
    app: &Shared,
    root: String,
    by: Option<String>,
    request_id: Option<String>,
    why: Option<&'static str>,
) -> anyhow::Result<crate::jobs::Submitted> {
    let app2 = app.clone();
    let work = move |job: Arc<crate::jobs::Running>| -> futures::future::BoxFuture<'static, anyhow::Result<()>> {
        Box::pin(async move {
            if let Some(w) = why {
                job.emit(Event::new(Level::Info, Kind::Note, w));
            }
            let spec = crate::indexer::Spec {
                root,
                repos: Vec::new(),
                llm: false,
                llm_key: None,
                git: Default::default(),
                rewrite: Vec::new(),
                paths: Vec::new(),
                steps: Vec::new(),
                tidy: true,
            };
            crate::indexer::run(&spec, job).await?;
            // Earlier versions the org map remembered may be gone now.
            app2.current.read().await.past.lock().await.clear();
            Ok(())
        })
    };
    app.jobs.submit("tidy", "tidy", by, request_id, work)
}

/// Queue the removal of old index versions; it waits for indexing before it, like any job.
pub(super) async fn tidy(
    who: super::Member,
    rid: Option<axum::Extension<super::RequestId>>,
    State(app): State<Shared>,
) -> Reply<api::IndexStarted> {
    let by = who.map(|w| w.email.clone());
    let run = async {
        let root = app
            .current
            .read()
            .await
            .data
            .root
            .clone()
            .context("read-only UI")?;
        run_here(&app, &root).await?;
        cleanup(&app, root, by, rid.map(|r| r.0 .0), None)
    };
    let s = run.await.map_err(fail)?;
    let r = s.job.record();
    let message = match (s.position, s.coalesced) {
        (None, _) => "removing old index versions".to_string(),
        (Some(n), false) => format!("queued (position {n})"),
        (Some(n), true) => format!("already queued (position {n})"),
    };
    Ok(Json(api::IndexStarted {
        ok: true,
        message,
        id: r.id,
        status: r.status,
        position: s.position,
    }))
}

/// Stop the running indexer and everything it started.
pub(super) async fn cancel(State(app): State<Shared>) -> Json<api::Done> {
    Json(api::Done::new(match app.jobs.running() {
        Some(job) => {
            job.cancel.cancel();
            "cancelling; work already saved stays"
        }
        None => "nothing is indexing",
    }))
}

pub(super) async fn job(State(app): State<Shared>) -> Json<api::IndexState> {
    let queued: Vec<api::QueuedJob> = app
        .jobs
        .queued()
        .iter()
        .enumerate()
        .map(|(i, q)| api::QueuedJob {
            id: q.id.clone(),
            kind: q.kind.clone(),
            position: i + 1,
            started_by: q.started_by.clone(),
            created: q.created.clone(),
        })
        .collect();
    let Some((j, events)) = app.jobs.latest() else {
        return Json(api::IndexState::Idle {
            running: false,
            events: Vec::new(),
            queued,
        });
    };
    Json(api::IndexState::Latest(api::LatestJob {
        id: j.id,
        running: !j.status.finished(),
        cancelled: j.status == Status::Cancelled,
        ok: j.status.finished().then_some(j.status == Status::Succeeded),
        status: j.status,
        events,
        started: j.started.unwrap_or(j.created),
        finished: j.finished,
        queued,
    }))
}

pub(super) async fn start(
    who: super::Member,
    rid: Option<axum::Extension<super::RequestId>>,
    State(app): State<Shared>,
    Json(q): Json<api::IndexRequest>,
) -> Reply<api::IndexStarted> {
    let by = who.map(|w| w.email.clone());
    let rid = rid.map(|r| r.0 .0);
    match begin(
        &app,
        q.llm,
        q.drop_unlisted,
        q.rewrite,
        q.paths,
        q.steps,
        None,
        by,
        rid,
    )
    .await
    {
        Ok(s) => {
            let message = match (s.position, s.coalesced) {
                (None, _) => "indexing started".to_string(),
                (Some(n), false) => format!("queued (position {n})"),
                (Some(n), true) => format!("the same indexing is already queued (position {n})"),
            };
            let r = s.job.record();
            Ok(Json(api::IndexStarted {
                ok: true,
                message,
                id: r.id,
                status: r.status,
                position: s.position,
            }))
        }
        Err(e) => Err(fail(e)),
    }
}

/// Queue `comindly link` over the listed repositories into the loaded index; it runs when the jobs
/// before it end, with the repositories and settings of that moment. `why` opens the log.
#[allow(clippy::too_many_arguments)]
pub(super) async fn begin(
    app: &Shared,
    llm: bool,
    drop_unlisted: bool,
    rewrite: Vec<crate::prompts::Task>,
    paths: Vec<String>,
    steps: Vec<crate::prompts::Task>,
    why: Option<String>,
    by: Option<String>,
    request_id: Option<String>,
) -> anyhow::Result<crate::jobs::Submitted> {
    anyhow::ensure!(
        llm || rewrite.is_empty(),
        "rewriting needs the LLM steps; start it with them"
    );
    anyhow::ensure!(
        paths.is_empty() || app.server.is_none(),
        "a team server indexes its own repository list; add repositories on its Repositories page"
    );
    let session = app.current.read().await.clone();
    let root = session.data.root.clone().context("read-only UI")?;
    run_here(app, &root).await?;
    if !drop_unlisted && paths.is_empty() {
        let indexed = session.data.graph.repos().into_iter().collect();
        let listed: Vec<String> = app
            .repos()
            .iter()
            .map(|r| worktree::name(Path::new(&r.path)))
            .collect();
        let missing: Vec<String> = unlisted(&indexed, &[], &listed)
            .into_iter()
            .map(|r| r.name)
            .collect();
        anyhow::ensure!(
            missing.is_empty(),
            "no folder here for {}, which the index has; add them first, or drop them from the index",
            missing.join(", ")
        );
    }
    let key = format!(
        "llm={llm} drop_unlisted={drop_unlisted} rewrite={rewrite:?} paths={paths:?} steps={steps:?}"
    );
    let request = serde_json::to_value(IndexRequest {
        llm,
        drop_unlisted,
        rewrite: rewrite.clone(),
        paths: paths.clone(),
        steps: steps.clone(),
    })?;
    app.jobs.submit_resumable(
        "index",
        &key,
        by,
        request_id,
        Some(request),
        index_work(app.clone(), llm, rewrite, paths, steps, why),
    )
}

/// What an indexing job needs to run again after a restart.
#[derive(serde::Serialize, serde::Deserialize)]
struct IndexRequest {
    llm: bool,
    drop_unlisted: bool,
    #[serde(default)]
    rewrite: Vec<crate::prompts::Task>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    steps: Vec<crate::prompts::Task>,
}

/// Continue the jobs a restart paused, and those of a server that stopped without pausing them.
pub(super) async fn carry_on(app: Shared) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        for job in app.jobs.resumable() {
            if job.0.kind != "index" {
                continue;
            }
            let Some(r) = job
                .0
                .request
                .clone()
                .and_then(|r| serde_json::from_value::<IndexRequest>(r).ok())
            else {
                continue;
            };
            let key = format!(
                "llm={} drop_unlisted={} rewrite={:?} paths={:?} steps={:?}",
                r.llm, r.drop_unlisted, r.rewrite, r.paths, r.steps
            );
            if let Err(e) = app.jobs.resume(
                &key,
                job,
                index_work(app.clone(), r.llm, r.rewrite, r.paths, r.steps, None),
            ) {
                crate::ui::warn(&format!("continuing a paused job: {e:#}"));
            }
        }
    }
}

/// Index the listed repositories into the loaded index, then load the result.
fn index_work(
    app: Shared,
    llm: bool,
    rewrite: Vec<crate::prompts::Task>,
    paths: Vec<String>,
    steps: Vec<crate::prompts::Task>,
    why: Option<String>,
) -> impl FnOnce(Arc<crate::jobs::Running>) -> futures::future::BoxFuture<'static, anyhow::Result<()>>
       + Send
       + 'static {
    move |job| {
        Box::pin(async move {
            if let Some(w) = why {
                job.emit(Event::new(Level::Info, Kind::Note, w));
            }
            let root = app
                .current
                .read()
                .await
                .data
                .root
                .clone()
                .context("read-only UI")?;
            let team = crate::team::load(&root)
                .await
                .map(|t| t.settings)
                .unwrap_or_default();
            let llm_key = llm
                .then(|| crate::credentials::llm_key(team.name.as_deref(), app.server.as_deref()).0)
                .flatten();
            let git = app
                .server
                .as_ref()
                .map(|s| {
                    s.secrets
                        .secret_names()
                        .into_iter()
                        .filter_map(|n| {
                            let host = n.strip_prefix("git:")?.to_string();
                            Some((host, s.secrets.secret(&n)?))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let spec = crate::indexer::Spec {
                root: root.clone(),
                repos: app.repos(),
                llm,
                llm_key,
                git,
                rewrite,
                paths,
                steps,
                tidy: false,
            };
            crate::indexer::run(&spec, job.clone()).await?;
            // Records written since the last run go into the ledger's snapshot.
            if let Err(e) = crate::ledger::Ledger::open(&root)?.compact().await {
                job.emit(Event::new(
                    Level::Warn,
                    Kind::Warning,
                    format!("ledger compaction failed: {e:#}"),
                ));
            }
            if let Err(e) = app.reload(&root).await {
                job.emit(Event::new(
                    Level::Error,
                    Kind::Error,
                    format!("reload failed: {e:#}"),
                ));
            }
            if let Err(e) = cleanup(&app, root, None, None, Some("After indexing")) {
                job.emit(Event::new(
                    Level::Warn,
                    Kind::Warning,
                    format!("cleanup not queued: {e:#}"),
                ));
            }
            Ok(())
        })
    }
}

/// With `auto_index` on, check every `auto_index_minutes` whether a default branch moved on the
/// remote (`git ls-remote`, no download) and queue a re-index when one did, with the LLM steps
/// when `auto_index_llm` is on.
pub(super) async fn watch(app: Shared) {
    let mut last = tokio::time::Instant::now();
    loop {
        // A short tick, so a changed interval applies without a restart.
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        let settings = app.settings();
        if !settings.auto_index || last.elapsed() < settings.auto_index_every {
            continue;
        }
        last = tokio::time::Instant::now();
        let result = match moved(&app).await {
            Ok(m) if m.is_empty() => "every default branch is indexed".to_string(),
            Ok(m) => {
                let why = format!("Automatic re-index: {} moved", m.join(", "));
                match begin(
                    &app,
                    settings.auto_index_llm,
                    false,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Some(why.clone()),
                    None,
                    None,
                )
                .await
                {
                    Ok(s) if s.coalesced => format!("{why}; a re-index is already queued"),
                    Ok(s) if s.position.is_some() => format!("{why}; queued"),
                    Ok(_) => why,
                    Err(e) => format!("{why}, not started: {e:#}"),
                }
            }
            Err(e) => format!("check failed: {e:#}"),
        };
        *app.watch.lock().await = api::WatchResult {
            checked: Some(chrono::Utc::now().to_rfc3339()),
            result,
        };
    }
}

/// Listed repositories whose remote default branch differs from what the index holds.
async fn moved(app: &Shared) -> anyhow::Result<Vec<String>> {
    let uri = super::graph_uri(&app.current.read().await.clone()).context("no index")?;
    let indexed = crate::index::read_indexed_repos(&uri)
        .await
        .unwrap_or_default();
    let repos = app.repos();
    let creds = crate::config::git_credentials(app.server.clone());
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for r in &repos {
            let p = Path::new(&r.path);
            let name = worktree::name(p);
            // After a restart the clone may be gone; asking the remote avoids a needless re-index.
            let head = match (p.exists(), &r.remote) {
                (true, _) => worktree::remote_default(p, creds.as_ref())?.1,
                (false, Some(url)) => worktree::remote_head(url, creds.as_ref())?.1,
                (false, None) => {
                    out.push(name);
                    continue;
                }
            };
            if !indexed_at(&indexed, &name, r.remote.as_deref(), &head) {
                out.push(name);
            }
        }
        anyhow::Ok(out)
    })
    .await?
}

/// Whether the index holds `head` for this repository, told apart from others of the same name
/// by its remote.
fn indexed_at(
    indexed: &[crate::index::IndexedRepo],
    name: &str,
    remote: Option<&str>,
    head: &str,
) -> bool {
    indexed
        .iter()
        .filter(|i| match (i.remote.as_deref(), remote) {
            (Some(a), Some(b)) => same_repo(a) == same_repo(b),
            _ => i.name == name,
        })
        .any(|i| head.starts_with(i.commit.as_str()) || i.commit.starts_with(head))
}

pub(super) async fn watch_state(State(app): State<Shared>) -> Json<api::IndexWatch> {
    let settings = app.settings();
    Json(api::IndexWatch {
        enabled: settings.auto_index,
        minutes: settings.auto_index_every.as_secs() / 60,
        last: app.watch.lock().await.clone(),
    })
}

/// A clone URL reduced to host and path, so HTTPS and SSH forms of one repository compare equal.
fn same_repo(url: &str) -> String {
    crate::hosting::managed_path(Path::new(&crate::config::data_dir()), url)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| url.to_string())
}

/// The repositories of a GitHub organisation or GitLab group, with the ones already here marked.
pub(super) async fn remote_list(
    State(app): State<Shared>,
    who: Option<axum::Extension<crate::server::Who>>,
    Json(q): Json<api::RemoteListRequest>,
) -> Reply<api::RemoteList> {
    let server = app.server.clone();
    let run = async {
        let source = crate::hosting::parse(&q.url)?;
        let given = q
            .token
            .filter(|t| !t.trim().is_empty())
            .map(|t| worktree::Auth {
                username: q
                    .username
                    .filter(|u| !u.trim().is_empty())
                    .unwrap_or_else(|| worktree::token_user(&source.host).into()),
                token: t.trim().to_string(),
            });
        let host = source.host.clone();
        let auth = match given.clone() {
            Some(a) => Some(a),
            None => {
                let server = server.clone();
                tokio::task::spawn_blocking(move || {
                    let local = server.is_none();
                    let token = crate::config::git_credentials(server).token(&host);
                    match token {
                        Some(token) => Some(worktree::Auth {
                            username: worktree::token_user(&host).into(),
                            token,
                        }),
                        None if local => worktree::helper_auth(&host),
                        None => None,
                    }
                })
                .await?
            }
        };
        let repos = crate::hosting::list(&source, auth.as_ref()).await?;
        let mut warning = None;
        if let Some(a) = given {
            let host = source.host.clone();
            match (&server, who) {
                (Some(server), Some(w)) => {
                    if let Err(e) = server.secrets.set_secret(
                        &w.email,
                        &crate::server::git_secret(&host),
                        &a.token,
                    ) {
                        warning = Some(format!("the token worked but was not kept: {e:#}"));
                    }
                }
                _ => tokio::task::spawn_blocking(move || worktree::approve(&host, &a)).await?,
            }
        }
        let here: Vec<String> = app
            .repos()
            .iter()
            .filter_map(|r| {
                r.remote
                    .clone()
                    .or_else(|| worktree::remote_url(Path::new(&r.path)))
            })
            .map(|u| same_repo(&u))
            .collect();
        let rows = repos
            .into_iter()
            .map(|repo| api::RemoteRow {
                listed: here.contains(&same_repo(&repo.clone_url)),
                repo,
            })
            .collect();
        anyhow::Ok(api::RemoteList {
            ok: true,
            provider: source.provider,
            host: source.host,
            owner: source.owner,
            repos: rows,
            warning,
        })
    };
    run.await
        .map(Json)
        .map_err(|e| match e.downcast_ref::<worktree::NeedsToken>() {
            Some(n) => {
                let error = api::ErrorDetail {
                    code: if n.refused {
                        "token_refused"
                    } else {
                        "needs_token"
                    }
                    .into(),
                    message: e.to_string(),
                    host: Some(n.host.clone()),
                    username: Some(n.username.clone()),
                };
                super::Failure(StatusCode::UNAUTHORIZED, error)
            }
            None => fail(e),
        })
}

/// Label just-added repositories, by the names they are listed and indexed under, with `teams`.
async fn label_added(
    app: &Shared,
    who: &super::Member,
    names: &[String],
    teams: &[String],
) -> anyhow::Result<()> {
    if teams.is_empty() || names.is_empty() {
        return Ok(());
    }
    super::team::change_teams(app, who, None, |t| {
        for n in names {
            t.label(n, teams);
        }
        Ok(())
    })
    .await
}

/// Add repositories by clone URL; comindly clones them into its own folder when indexing.
pub(super) async fn remote_add(
    who: super::Member,
    State(app): State<Shared>,
    Cur(s): Cur,
    Json(q): Json<api::RemoteAddRequest>,
) -> Reply<api::Done> {
    let run = async {
        let mut list = app.repos();
        let mut added = 0;
        let mut named = Vec::new();
        for url in &q.urls {
            let path = crate::hosting::managed_path(Path::new(&crate::config::data_dir()), url)?
                .to_string_lossy()
                .into_owned();
            named.push(worktree::name(Path::new(&path)));
            if !list.iter().any(|r| r.path == path) {
                list.push(RepoEntry {
                    path,
                    remote: Some(url.clone()),
                });
                added += 1;
            }
        }
        app.set_repos(who.as_ref().map(|w| w.email.as_str()), &list)?;
        label_added(&app, &who, &named, &q.teams).await?;
        let mut shared = 0;
        if q.share {
            let root = s.data.root.clone().context("no index to share with")?;
            let stored = crate::team::load(&root).await?;
            let mut settings = stored.settings;
            for url in &q.urls {
                if !settings
                    .repos
                    .iter()
                    .any(|u| same_repo(u) == same_repo(url))
                {
                    settings.repos.push(url.clone());
                    shared += 1;
                }
            }
            if shared > 0 {
                crate::config::save_team(&root, &settings, stored.version).await?;
                app.set_team(settings);
            }
        }
        anyhow::Ok(match (added, q.share) {
            (_, true) => format!(
                "added {added}, {shared} new for the org; press Index now to clone and index them"
            ),
            _ => format!("added {added}; press Index now to clone and index them"),
        })
    };
    run.await.map(|m| Json(api::Done::new(m))).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::IndexedRepo;

    fn repo(remote: &str, commit: &str) -> IndexedRepo {
        IndexedRepo {
            name: "account-setup".into(),
            commit: commit.into(),
            remote: Some(remote.into()),
            branch: Some("main".into()),
        }
    }

    #[test]
    fn repositories_of_the_same_name_are_told_apart_by_their_remote() {
        let a = "https://git.example.com/acme/billing/account-setup.git";
        let b = "git@git.example.com:acme/web/account-setup.git";
        let indexed = [repo(a, "aa8f6b3"), repo(b, "df05c17")];
        assert!(indexed_at(&indexed, "account-setup", Some(a), "aa8f6b3e1"));
        assert!(indexed_at(&indexed, "account-setup", Some(b), "df05c17c2"));
        assert!(!indexed_at(&indexed, "account-setup", Some(a), "df05c17c2"));
        assert!(!indexed_at(&indexed, "account-setup", Some(a), "0123abc"));
    }

    #[test]
    fn an_index_without_remotes_is_matched_by_name() {
        let mut old = repo("x", "aa8f6b3");
        old.remote = None;
        assert!(indexed_at(
            &[old.clone()],
            "account-setup",
            Some("https://git.example.com/a.git"),
            "aa8f6b3"
        ));
        assert!(!indexed_at(&[old], "billing-api", None, "aa8f6b3"));
    }
}
