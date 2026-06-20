import { useEffect, useState } from "react";
import { fetchUsers, setUserRole, type UserRow, type UserRole } from "./api";

/**
 * Tier 2 — minimal admin Users screen (closes the RBAC admin gap).
 *
 * Lists every user with their global role + a dropdown to change it. Mirrors
 * Teams.tsx: the server is the real gate (`require_admin` on both endpoints) —
 * this screen is only rendered for admins (App gates on `canAdmin`). The
 * last-admin demotion guard lives server-side (409); we surface its message.
 */
const ROLES: UserRole[] = ["admin", "member", "viewer"];

export function Users() {
  const [users, setUsers] = useState<UserRow[]>([]);
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    fetchUsers().then(setUsers).catch(() => {});
  };
  useEffect(refresh, []);

  const changeRole = async (username: string, role: UserRole) => {
    setError(null);
    try {
      await setUserRole(username, role);
      refresh();
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e));
      refresh(); // re-sync the select back to the server's truth on failure.
    }
  };

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Users
          {users.length > 0 && <span className="count">{users.length}</span>}
        </h2>
      </div>

      {users.length === 0 ? (
        <p className="empty">No users yet.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>Username</th>
              <th>Role</th>
              <th>Source</th>
            </tr>
          </thead>
          <tbody>
            {users.map((u) => (
              <tr key={u.username}>
                <td>{u.username}</td>
                <td>
                  <select
                    className="chip"
                    value={u.role}
                    onChange={(e) => changeRole(u.username, e.target.value as UserRole)}
                  >
                    {ROLES.map((r) => (
                      <option key={r} value={r}>
                        {r}
                      </option>
                    ))}
                  </select>
                </td>
                <td className="muted">{u.external ? "SSO" : "password"}</td>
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
