import { Link } from "react-router";
import type { Job } from "../lib/api";
import { duration, num, StatusBadge, Time } from "./ui";

export function JobsTable({ jobs, showMigration = true }: { jobs: Job[]; showMigration?: boolean }) {
  return (
    <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
      <table className="table">
        <thead>
          <tr>
            <th scope="col">Job</th>
            {showMigration && <th scope="col">Migration</th>}
            <th scope="col">Kind</th>
            <th scope="col">Status</th>
            <th scope="col">Rows written</th>
            <th scope="col">Started</th>
            <th scope="col">Duration</th>
            <th scope="col">By</th>
          </tr>
        </thead>
        <tbody>
          {jobs.map((j) => (
            <tr key={j.id}>
              <td>
                <Link to={`/jobs/${j.id}`} className="link font-medium">
                  #{j.id}
                </Link>
              </td>
              {showMigration && (
                <td>
                  {j.migration_id ? (
                    <Link to={`/migrations/${j.migration_id}`} className="link">
                      {j.migration_name}
                    </Link>
                  ) : (
                    <span title="The migration was deleted">{j.migration_name}</span>
                  )}
                </td>
              )}
              <td className="capitalize">{j.kind}</td>
              <td>
                <StatusBadge status={j.status} />
              </td>
              <td className="tabular-nums">{j.kind === "run" ? num(j.rows_written) : "—"}</td>
              <td>
                <Time at={j.started_at ?? j.created_at} />
              </td>
              <td className="tabular-nums">{duration(j.duration_s)}</td>
              <td className="text-muted">{j.requested_by}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
