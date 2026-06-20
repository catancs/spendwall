import { useEffect, useState } from "react";
import {
  fetchTeams,
  createTeam,
  deleteTeam,
  fetchAgentAssignments,
  assignAgent,
  unassignAgent,
  type TeamRow,
  type AgentAssignmentRow,
} from "./api";

/**
 * Tier 2 Phase 2A — minimal admin Team-management screen.
 *
 * Intentionally lean: create/delete teams and assign agents to a team (the two
 * controls that drive spend attribution + visibility). Membership editing is
 * exposed by the API (`/api/teams/{id}/members`) and can be surfaced here later;
 * for now operators can add members via the API/SSO. The server is the gate —
 * this screen is only rendered for admins (App gates on `canAdmin`).
 */
export function Teams() {
  const [teams, setTeams] = useState<TeamRow[]>([]);
  const [assignments, setAssignments] = useState<AgentAssignmentRow[]>([]);
  const [name, setName] = useState("");
  const [agentId, setAgentId] = useState("");
  const [assignTeam, setAssignTeam] = useState<number | "">("");
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    fetchTeams().then(setTeams).catch(() => {});
    fetchAgentAssignments().then(setAssignments).catch(() => {});
  };
  useEffect(refresh, []);

  const teamName = (id: number) => teams.find((t) => t.id === id)?.name ?? `#${id}`;

  const submitTeam = async () => {
    setError(null);
    if (!name.trim()) return;
    try {
      await createTeam(name.trim());
      setName("");
      refresh();
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e));
    }
  };

  const submitAssign = async () => {
    setError(null);
    if (!agentId.trim() || assignTeam === "") return;
    try {
      await assignAgent(agentId.trim(), Number(assignTeam));
      setAgentId("");
      refresh();
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e));
    }
  };

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Teams
          {teams.length > 0 && <span className="count">{teams.length}</span>}
        </h2>
      </div>

      <div className="item">
        <div className="chips" style={{ alignItems: "center" }}>
          <input
            className="chip"
            placeholder="new team name"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
          <button className="btn btn-primary" onClick={submitTeam}>
            Create team
          </button>
        </div>
      </div>

      {teams.length === 0 ? (
        <p className="empty">No teams yet. Create one, then assign agents to scope their spend.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>ID</th>
              <th>Name</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {teams.map((t) => (
              <tr key={t.id}>
                <td>{t.id}</td>
                <td>{t.name}</td>
                <td className="num">
                  <button
                    className="btn btn-danger"
                    onClick={async () => {
                      if (!confirm(`Delete team "${t.name}"? Memberships + agent assignments are removed.`))
                        return;
                      await deleteTeam(t.id);
                      refresh();
                    }}
                  >
                    Delete
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      <div className="card-h" style={{ marginTop: 16 }}>
        <h2>Agent assignments</h2>
      </div>
      <div className="item">
        <div className="chips" style={{ alignItems: "center" }}>
          <input
            className="chip"
            placeholder="agent id"
            value={agentId}
            onChange={(e) => setAgentId(e.target.value)}
          />
          <select
            className="chip"
            value={assignTeam}
            onChange={(e) => setAssignTeam(e.target.value === "" ? "" : Number(e.target.value))}
          >
            <option value="">team…</option>
            {teams.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}
              </option>
            ))}
          </select>
          <button className="btn btn-primary" onClick={submitAssign}>
            Assign
          </button>
        </div>
      </div>

      {assignments.length > 0 && (
        <table className="table">
          <thead>
            <tr>
              <th>Agent</th>
              <th>Team</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {assignments.map((a) => (
              <tr key={a.agent_id}>
                <td>{a.agent_id}</td>
                <td className="muted">{teamName(a.team_id)}</td>
                <td className="num">
                  <button
                    className="btn btn-danger"
                    onClick={async () => {
                      await unassignAgent(a.agent_id);
                      refresh();
                    }}
                  >
                    Unassign
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      {error && (
        <div className="item-note" style={{ color: "var(--bad)" }}>
          {error}
        </div>
      )}
    </div>
  );
}
