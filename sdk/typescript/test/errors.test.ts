import { describe, it, expect } from "vitest";
import {
  SpendwallError,
  BlockedError,
  ApprovalRequiredError,
  SpendwallVersionMismatch,
} from "../src/errors.js";

describe("error subclass identity", () => {
  it("BlockedError is an instance of SpendwallError and Error", () => {
    const err = new BlockedError("daily", 100, 50);
    expect(err).toBeInstanceOf(BlockedError);
    expect(err).toBeInstanceOf(SpendwallError);
    expect(err).toBeInstanceOf(Error);
    expect(err.name).toBe("BlockedError");
    expect(err.capId).toBe("daily");
    expect(err.projectedCents).toBe(100);
    expect(err.limitCents).toBe(50);
    expect(err.message).toMatch(/daily/);
    expect(err.message).toMatch(/100c/);
    expect(err.message).toMatch(/50c/);
  });

  it("ApprovalRequiredError carries caps and reason", () => {
    const err = new ApprovalRequiredError(["weekly", "monthly"], "timeout");
    expect(err).toBeInstanceOf(ApprovalRequiredError);
    expect(err).toBeInstanceOf(SpendwallError);
    expect(err).toBeInstanceOf(Error);
    expect(err.name).toBe("ApprovalRequiredError");
    expect(err.approvalCaps).toEqual(["weekly", "monthly"]);
    expect(err.reason).toBe("timeout");
  });

  it("ApprovalRequiredError defaults reason to denied", () => {
    const err = new ApprovalRequiredError(["c"]);
    expect(err.reason).toBe("denied");
  });

  it("SpendwallVersionMismatch reports both versions", () => {
    const err = new SpendwallVersionMismatch("9.9.9", "v1");
    expect(err).toBeInstanceOf(SpendwallVersionMismatch);
    expect(err).toBeInstanceOf(SpendwallError);
    expect(err.daemonVersion).toBe("9.9.9");
    expect(err.clientExpected).toBe("v1");
  });

  it("preserves cause chain when provided", () => {
    const root = new Error("socket closed");
    const err = new BlockedError("c", 1, 0, { cause: root });
    expect(err.cause).toBe(root);
  });

  it("does not set cause when omitted", () => {
    const err = new BlockedError("c", 1, 0);
    expect(err.cause).toBeUndefined();
  });
});
