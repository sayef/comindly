import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Check, CircleSlash, Clock, Copy, FolderGit2, Loader2, PauseCircle, X } from "lucide-react";
import { Link, NavLink, useParams, useSearchParams } from "react-router";
import { useEffect, useRef } from "react";
import { ConfirmButton } from "@/components/confirm";
import { duration, IndexLog, shortStatus, useCopy } from "@/components/index-log";
import { PageHeader } from "@/components/page-header";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { api, type JobRow, type JobStatus } from "@/lib/api";
import { useAccess } from "@/lib/me";
import { ago, cn } from "@/lib/utils";

const KIND: Record<string, string> = { index: "Indexing", tidy: "Removing old versions" };
const kind = (k: string) => KIND[k] ?? k[0].toUpperCase() + k.slice(1);
/** "Today, 15:53", "Yesterday, 09:10" or "23 Oct, 18:02". */
function when(iso: string): string {
  const d = new Date(iso);
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const day = (n: number) => new Date(Date.now() - n * 86_400_000).toDateString();
  if (d.toDateString() === day(0)) return `Today, ${time}`;
  if (d.toDateString() === day(1)) return `Yesterday, ${time}`;
  return `${d.toLocaleDateString([], { day: "numeric", month: "short" })}, ${time}`;
}

const active = (s: JobStatus) => s === "queued" || s === "running" || s === "paused";

const STATUS: Record<JobStatus, { label: string; badge: "brand" | "warning" | "danger" | "outline" | "default" }> = {
  queued: { label: "Queued", badge: "outline" },
  running: { label: "Running", badge: "brand" },
  succeeded: { label: "Succeeded", badge: "brand" },
  failed: { label: "Failed", badge: "danger" },
  cancelled: { label: "Cancelled", badge: "default" },
  interrupted: { label: "Interrupted", badge: "warning" },
  paused: { label: "Paused for a restart", badge: "outline" },
};

function StatusIcon({ status, className }: { status: JobStatus; className?: string }) {
  return (
    <>
      <StatusGlyph status={status} className={className} />
      <span className="sr-only">{STATUS[status].label}: </span>
    </>
  );
}

function StatusGlyph({ status, className }: { status: JobStatus; className?: string }) {
  const c = cn("size-4 shrink-0", className);
  if (status === "running") return <Loader2 className={cn(c, "animate-spin text-brand")} />;
  if (status === "queued") return <Clock className={cn(c, "text-muted-foreground")} />;
  if (status === "succeeded") return <Check className={cn(c, "text-brand")} />;
  if (status === "failed") return <X className={cn(c, "text-danger")} />;
  if (status === "interrupted") return <AlertTriangle className={cn(c, "text-warning")} />;
  if (status === "paused") return <PauseCircle className={cn(c, "text-muted-foreground")} />;
  return <CircleSlash className={cn(c, "text-muted-foreground")} />;
}

function took(j: JobRow): string {
  if (!j.started) return "";
  const end = j.finished ? new Date(j.finished).getTime() : Date.now();
  return duration(end - new Date(j.started).getTime());
}

const FILTERS = ["all", "running", "queued", "succeeded", "failed"] as const;
type Filter = (typeof FILTERS)[number];
const failedLike = (s: JobStatus) => s === "failed" || s === "interrupted";
const matches = (f: Filter, s: JobStatus) => f === "all" || (f === "failed" ? failedLike(s) : s === f);

/** The list's sections: what is under way first, then one per day. */
function section(j: JobRow): string {
  if (active(j.status)) return "Now";
  const d = new Date(j.created).toDateString();
  if (d === new Date().toDateString()) return "Today";
  if (d === new Date(Date.now() - 86_400_000).toDateString()) return "Yesterday";
  return new Date(j.created).toLocaleDateString([], { weekday: "long", day: "numeric", month: "short" });
}

function Tile({
  label,
  value,
  note,
  icon,
  on,
  tone,
  onClick,
}: {
  label: string;
  value: number;
  note: string;
  icon: React.ReactNode;
  on: boolean;
  tone?: "brand" | "danger";
  onClick: () => void;
}) {
  return (
    <button
      onClick={onClick}
      aria-pressed={on}
      className={cn(
        "flex min-w-0 flex-col gap-1.5 rounded-lg border bg-card px-4 py-3.5 text-left transition-colors duration-100 hover:border-input",
        on && "border-brand/60 bg-accent hover:border-brand/60",
      )}
    >
      <span className="flex items-center justify-between gap-2">
        <span className="text-sm font-semibold">{label}</span>
        {icon}
      </span>
      <span className={cn("nums text-[26px] font-semibold tracking-[-0.02em]", value > 0 && tone === "danger" && "text-danger", value > 0 && tone === "brand" && "text-brand")}>{value}</span>
      <span className="truncate text-xs text-muted-foreground">{note}</span>
    </button>
  );
}

/** Runs, and for admins on a server the changes people made: the two kinds of activity. */
export function ActivityTabs() {
  const { me } = useAccess();
  if (me?.mode !== "server" || me.role !== "admin") return null;
  const tab = ({ isActive }: { isActive: boolean }) =>
    `flex h-8 items-center rounded-md px-3 text-xs font-semibold pointer-coarse:h-11 transition-colors duration-100 ${isActive ? "bg-card text-foreground shadow-[0_1px_2px_var(--shadow-ink)]" : "text-muted-foreground hover:text-foreground"}`;
  const runs = ({ isActive }: { isActive: boolean }) => tab({ isActive: isActive && !window.location.pathname.endsWith("/changes") });
  return (
    <nav className="flex w-fit max-w-full flex-wrap gap-0.5 rounded-lg bg-secondary p-0.5" aria-label="Activity">
      <NavLink to="/activity" className={runs}>
        Runs
      </NavLink>
      <NavLink to="/activity/changes" className={tab}>
        Changes
      </NavLink>
    </nav>
  );
}

/** Background work, waiting, running or done, each run with its log. */
export function ActivityPage() {
  const { id } = useParams();
  const { me } = useAccess();
  const who = (j: JobRow) => j.started_by ?? (me?.mode === "server" ? "automatic" : "this machine");
  const [params, setParams] = useSearchParams();
  const filter: Filter = FILTERS.find((f) => f === params.get("status")) ?? "all";
  const setFilter = (f: Filter) => setParams(f === "all" ? {} : { status: f }, { replace: true });
  const search = params.toString() ? `?${params}` : "";
  const jobs = useQuery({
    queryKey: ["jobs"],
    queryFn: api.jobs,
    refetchInterval: (q) => (q.state.data?.some((j) => active(j.status)) ? 1500 : 15_000),
  });
  const current = useQuery({ queryKey: ["index-job"], queryFn: api.indexJob });
  const all = jobs.data ?? [];
  const shown = all.filter((j) => matches(filter, j.status));
  const selected = id ?? (all.find((j) => j.status === "running") ?? all[0])?.id;
  const detail = useRef<HTMLDivElement>(null);
  // Stacked under the list on narrow screens, a chosen run's details are brought into view.
  useEffect(() => {
    if (id && window.matchMedia("(max-width: 1023px)").matches) detail.current?.scrollIntoView({ block: "start", behavior: "smooth" });
  }, [id]);
  const count = (f: Filter) => all.filter((j) => matches(f, j.status)).length;
  const lastOk = all.find((j) => j.status === "succeeded");
  const lastBad = all.find((j) => failedLike(j.status));
  const toggle = (f: Filter) => setFilter(filter === f ? "all" : f);
  const sections: [string, JobRow[]][] = [];
  for (const j of shown) {
    const name = section(j);
    const last = sections[sections.length - 1];
    if (last?.[0] === name) last[1].push(j);
    else sections.push([name, [j]]);
  }

  return (
    <div className="flex flex-col gap-5">
      <PageHeader title="Activity">
        What comindly works on in the background: what waits in the queue, what runs now and how each run went, step by step.
      </PageHeader>
      <ActivityTabs />

      {jobs.isLoading ? (
        <Skeleton className="h-96" />
      ) : all.length === 0 ? (
        <Card className="flex flex-col items-start gap-2 px-5 py-8">
          <p className="font-semibold">No activity yet</p>
          <p className="max-w-[68ch] text-muted-foreground">
            Each indexing run shows up here with its steps, warnings and cost. Start one from the repositories in the settings.
          </p>
          <Button variant="outline" className="mt-2" asChild>
            <Link to="/repositories">
              <FolderGit2 /> Open repositories
            </Link>
          </Button>
        </Card>
      ) : (
        <>
          <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
            <Tile
              label="Running"
              value={count("running")}
              note={current.data?.running ? shortStatus(current.data.events) || "Starting" : "Nothing running"}
              icon={<Loader2 className={cn("size-4 text-muted-foreground", count("running") > 0 && "animate-spin text-brand")} />}
              tone="brand"
              on={filter === "running"}
              onClick={() => toggle("running")}
            />
            <Tile
              label="Queued"
              value={count("queued")}
              note={count("queued") ? "Starts when the running one ends" : "Queue empty"}
              icon={<Clock className="size-4 text-muted-foreground" />}
              on={filter === "queued"}
              onClick={() => toggle("queued")}
            />
            <Tile
              label="Succeeded"
              value={count("succeeded")}
              note={lastOk ? `Last ${ago(lastOk.finished ?? lastOk.created)}` : "None yet"}
              icon={<Check className="size-4 text-brand" />}
              on={filter === "succeeded"}
              onClick={() => toggle("succeeded")}
            />
            <Tile
              label="Failed"
              value={count("failed")}
              note={lastBad ? `Last ${ago(lastBad.finished ?? lastBad.created)}` : "None kept"}
              icon={<X className={cn("size-4 text-muted-foreground", lastBad && "text-danger")} />}
              tone="danger"
              on={filter === "failed"}
              onClick={() => toggle("failed")}
            />
          </div>

          <div className="grid min-w-0 gap-6 lg:grid-cols-[minmax(0,340px)_minmax(0,1fr)]">
            <Card className="h-fit overflow-hidden">
              <div className="max-h-[70vh] overflow-y-auto">
                {sections.map(([name, rows]) => (
                  <section key={name}>
                    <h3 className="eyebrow sticky top-0 z-10 flex items-center justify-between border-b bg-card px-4 py-2">
                      {name}
                      <span className="nums">{rows.length}</span>
                    </h3>
                    <ul>
                      {rows.map((j) => (
                        <li key={j.id}>
                          <Link
                            to={`/activity/${j.id}${search}`}
                            aria-current={j.id === selected ? "page" : undefined}
                            className={cn(
                              "flex w-full items-start gap-3 border-b px-4 py-3 text-left transition-colors duration-100 hover:bg-muted/60",
                              j.id === selected && "bg-accent hover:bg-accent",
                            )}
                          >
                            <StatusIcon status={j.status} className="mt-0.5" />
                            <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                              <span className="flex items-center gap-2 text-sm font-medium">
                                {kind(j.kind)}
                                {j.status === "queued" && j.position != null && <span className="nums text-xs font-normal text-muted-foreground">number {j.position} in the queue</span>}
                              </span>
                              <span className="truncate text-xs text-muted-foreground">
                                {new Date(j.created).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}, by {who(j)}
                              </span>
                            </span>
                            <span className="nums shrink-0 pt-0.5 text-xs text-muted-foreground">{took(j)}</span>
                          </Link>
                        </li>
                      ))}
                    </ul>
                  </section>
                ))}
                {shown.length === 0 && (
                  <p className="px-4 py-6 text-muted-foreground">
                    No run matches this filter.{" "}
                    <button className="font-semibold text-brand hover:underline" onClick={() => setFilter("all")}>
                      Show everything
                    </button>
                  </p>
                )}
              </div>
              <p className="border-t px-4 py-2 text-xs text-muted-foreground">The last 50 runs are kept.</p>
            </Card>
            {selected && (
              <div ref={detail} className="min-w-0 scroll-mt-4">
                <Detail id={selected} who={who} />
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}

function Detail({ id, who }: { id: string; who: (j: JobRow) => string }) {
  const qc = useQueryClient();
  const { admin } = useAccess();
  const { copy, state: copied, live } = useCopy();
  const job = useQuery({
    queryKey: ["job", id],
    queryFn: () => api.job(id),
    refetchInterval: (q) => (q.state.data && active(q.state.data.job.status) ? 1000 : false),
  });
  const cancel = useMutation({
    mutationFn: () => api.cancelJob(id),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["job", id] });
      qc.invalidateQueries({ queryKey: ["jobs"] });
      qc.invalidateQueries({ queryKey: ["index-job"] });
    },
  });
  if (job.isLoading) return <Skeleton className="h-96" />;
  if (!job.data) return <Card className="p-6 text-sm text-muted-foreground">This job is no longer kept.</Card>;
  const { job: j, events, position } = job.data;

  return (
    <Card className="min-w-0">
      <div className="flex flex-wrap items-start justify-between gap-3 border-b px-5 py-4">
        <div className="flex min-w-0 flex-col gap-1.5">
          <div className="flex items-center gap-2.5">
            <h2 className="text-[17px] font-semibold tracking-[-0.02em]">{kind(j.kind)}</h2>
            <Badge variant={STATUS[j.status].badge}>{STATUS[j.status].label}</Badge>
            {j.status === "queued" && position != null && <span className="text-xs text-muted-foreground">position {position}</span>}
          </div>
          <dl className="flex flex-wrap gap-x-5 gap-y-1 text-xs text-muted-foreground">
            <Meta label="By">{who(j)}</Meta>
            <Meta label={j.started ? "Started" : "Queued at"}>{when(j.started ?? j.created)}</Meta>
            {j.finished && <Meta label="Took">{took(j)}</Meta>}
            {j.request_id && (
              <Meta label="Request">
                <button
                  className="flex items-center gap-1 font-mono hover:text-foreground"
                  title="Copy the request id, to find this run in the server's logs"
                  aria-label={`Copy request id ${j.request_id}`}
                  onClick={() => copy(j.request_id!)}
                >
                  {j.request_id.slice(0, 12)}
                  {copied(j.request_id) === "copied" ? <Check className="size-3" /> : <Copy className="size-3" />}
                  {copied(j.request_id) === "failed" && <span className="font-sans">Could not copy</span>}
                </button>
                {live}
              </Meta>
            )}
          </dl>
        </div>
        {admin && active(j.status) && (
          <ConfirmButton
            variant="outline"
            size="sm"
            loading={cancel.isPending}
            question={j.status === "queued" ? "Take this run off the queue?" : "Stop this run? What it indexed so far is discarded."}
            confirmLabel={j.status === "queued" ? "Remove" : "Stop run"}
            onConfirm={() => cancel.mutate()}
          >
            {j.status === "queued" ? "Remove from queue" : "Stop"}
          </ConfirmButton>
        )}
      </div>
      <div className="flex flex-col gap-4 p-5">
        {j.error && (
          <div className="flex items-start gap-2.5 rounded-md bg-danger/10 px-3.5 py-2.5 text-sm text-danger">
            <X className="mt-0.5 size-4 shrink-0" />
            <span className="[overflow-wrap:anywhere]">{j.error}</span>
          </div>
        )}
        <TokenHint text={`${j.error ?? ""} ${JSON.stringify(events)}`} />
        {j.status === "queued" ? (
          <p className="text-sm text-muted-foreground">Waiting for the running job to end; its steps show here once it starts.</p>
        ) : events.length ? (
          <IndexLog events={events} running={j.status === "running"} status={j.status} started={j.started} finished={j.finished} />
        ) : (
          <p className="text-sm text-muted-foreground">This run left no log.</p>
        )}
      </div>
    </Card>
  );
}

/** A run that could not fetch because a host refused its token: the way to fix it. */
function TokenHint({ text }: { text: string }) {
  const { admin } = useAccess();
  const host = /the ([a-z0-9.-]+) token (?:has expired|was refused)/i.exec(text)?.[1];
  if (!host) return null;
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md bg-warning/10 px-3.5 py-2.5 text-sm">
      <span className="min-w-0 flex-1">
        {host} refused the stored token, so this run used the code fetched before.{admin ? "" : ` Ask an admin to update it in Settings → Integrations.`}
      </span>
      {admin && (
        <Button asChild size="sm" variant="outline">
          <Link to={`/settings/integrations#secret-git:${host}`}>Update token</Link>
        </Button>
      )}
    </div>
  );
}

function Meta({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-center gap-1.5">
      <dt>{label}</dt>
      <dd className="text-foreground">{children}</dd>
    </div>
  );
}
