import { Link } from "react-router";
import { useQuery } from "@tanstack/react-query";
import { Database, Workflow } from "lucide-react";
import { get, type Overview as O } from "../lib/api";
import { useAuth } from "../lib/auth";
import { Card, Empty, ErrorNote, Loading, num, PageHeader, Stat, Time } from "../components/ui";
import { JobsChart } from "../components/JobsChart";
import { JobsTable } from "../components/JobsTable";

export function Overview() {
  const { can } = useAuth();
  const q = useQuery({ queryKey: ["overview"], queryFn: () => get<O>("/overview"), refetchInterval: 10_000 });
  const o = q.data;
  const d30 = o?.last_30_days;
  const verified = d30 ? d30.verifications_passed + d30.verifications_not_passed : 0;

  return (
    <>
      <PageHeader title="Overview" description="Everything on this page is computed from the jobs, connections and schedules this server has recorded." />
      <ErrorNote error={q.error} />
      {!o ? (
        q.isLoading && <Loading rows={4} />
      ) : o.connections === 0 && o.migrations === 0 ? (
        <Card>
          <Empty icon={<Database size={28} />} title="Nothing here yet">
            Start by adding the databases you migrate between, then describe the mapping in a migration.
            {can("operator") && (
              <div className="mt-4 flex justify-center gap-2">
                <Link to="/connections?new=1" className="btn btn-primary">
                  Add a connection
                </Link>
              </div>
            )}
          </Empty>
        </Card>
      ) : (
        <div className="space-y-6">
          <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
            <Stat label="Active jobs" value={num(o.jobs_active)} hint="Queued or running now" />
            <Stat label="Rows written (30 days)" value={num(d30?.rows_written)} hint="By runs whose copy completed" />
            <Stat
              label="Verifications passed (30 days)"
              value={verified ? `${d30!.verifications_passed} of ${verified}` : "—"}
              hint={verified ? `${d30!.verifications_not_passed} did not pass` : "No verification has completed yet"}
            />
            <Stat
              label="Next scheduled job"
              value={o.next_schedule ? <Time at={o.next_schedule.at} /> : "None"}
              hint={o.next_schedule ? `${o.next_schedule.kind} · ${o.next_schedule.migration_name}` : `${o.schedules_enabled} schedules enabled`}
            />
          </div>
          <Card title="Jobs per day (last 14 days)">
            <JobsChart days={o.daily} />
          </Card>
          <Card
            title="Recent jobs"
            actions={
              <Link to="/history" className="link text-sm">
                All history
              </Link>
            }
          >
            {o.recent_jobs.length ? (
              <JobsTable jobs={o.recent_jobs} />
            ) : (
              <Empty icon={<Workflow size={26} />} title="No jobs yet">
                Open a migration and start a run or a verification.
              </Empty>
            )}
          </Card>
          <div className="grid gap-4 sm:grid-cols-2">
            <Stat label="Connections" value={<Link className="link" to="/connections">{num(o.connections)}</Link>} />
            <Stat label="Migrations" value={<Link className="link" to="/migrations">{num(o.migrations)}</Link>} />
          </div>
        </div>
      )}
    </>
  );
}
