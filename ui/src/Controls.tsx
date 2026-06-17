import { useEffect, useState } from "react";
import { fetchKillSwitch, postKillSwitch, fetchPerAgent, type KillSwitchState } from "./api";
import { connectEvents } from "./ws";

export function Controls() {
  const [ks, setKs] = useState<KillSwitchState>({ global: false, agents: [] });
  const [agents, setAgents] = useState<string[]>([]);

  const refresh = () => {
    fetchKillSwitch().then(setKs);
    fetchPerAgent(1440).then((rows) => setAgents(rows.map((r) => r.agent_id)));
  };

  useEffect(() => {
    refresh();
    const disconnect = connectEvents((ev) => {
      if (ev.kind === "kill_switch_changed") refresh();
    });
    return disconnect;
  }, []);

  const toggleGlobal = async () => {
    if (!ks.global && !confirm("Pause ALL spend across every agent?")) return;
    await postKillSwitch("global", !ks.global, "panel");
    refresh();
  };
  const toggleAgent = async (id: string, stop: boolean) => {
    await postKillSwitch(`agent:${id}`, stop, "panel");
    refresh();
  };

  const stopped = new Set(ks.agents.filter((a) => a.stopped).map((a) => a.agent_id));
  const list = Array.from(new Set([...agents, ...stopped])).sort();

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>Controls</h2>
        <span className="meta">kill switch</span>
      </div>
      <div className="item">
        <div className="item-top">
          <span className="item-agent">Pause all spend</span>
          {ks.global && <span className="badge badge-bad">paused</span>}
          <button
            className={"btn" + (ks.global ? "" : " btn-danger")}
            style={{ marginLeft: "auto" }}
            onClick={toggleGlobal}
          >
            {ks.global ? "Resume all" : "Pause all"}
          </button>
        </div>
      </div>
      {list.length === 0 ? (
        <p className="empty">No agents seen yet.</p>
      ) : (
        list.map((id) => {
          const isStopped = stopped.has(id);
          return (
            <div className="item" key={id}>
              <div className="item-top">
                <span className="item-agent">{id}</span>
                {isStopped && <span className="badge badge-warn">stopped</span>}
                <button
                  className={"btn" + (isStopped ? "" : " btn-danger")}
                  style={{ marginLeft: "auto" }}
                  onClick={() => toggleAgent(id, !isStopped)}
                >
                  {isStopped ? "Release" : "Stop"}
                </button>
              </div>
            </div>
          );
        })
      )}
    </div>
  );
}
