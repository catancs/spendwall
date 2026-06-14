export { SpendwallClient } from "./client.js";
export type {
  PolicyCheckArgs,
  PolicyCheckResponse,
  SpendwallClientOptions,
} from "./client.js";
export {
  SpendwallError,
  BlockedError,
  ApprovalRequiredError,
  DaemonNotRunningError,
  DaemonSpawnError,
  SpendwallVersionMismatch,
} from "./errors.js";
export type { Mode } from "./modes.js";
export { resolveMode } from "./modes.js";
export { ensureDaemon } from "./lifecycle.js";
export { findDaemonBinary, resolveBundledBinary } from "./lifecycle.js";
export type { EnsureDaemonOptions, EnsureDaemonResult } from "./lifecycle.js";
