/**
 * Stub UDS HTTP server for SDK tests. Replays a queue of canned responses
 * and records each incoming request (method, path, headers, body) so tests
 * can assert wire-level details without mocking inside the SDK.
 */

import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { unlinkSync, existsSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export interface UdsResponse {
  status: number;
  body: string;
  contentType?: string;
}

export interface UdsRecordedRequest {
  method: string;
  url: string;
  headers: Record<string, string | string[] | undefined>;
  body: string;
}

export interface FakeUds {
  socketPath: string;
  requests: UdsRecordedRequest[];
  close: () => Promise<void>;
}

/**
 * Pick a short socket path inside a fresh tmp dir. macOS limits AF_UNIX
 * paths to 104 chars (Linux 108) — using `mkdtemp` keeps us well under that.
 */
export function makeSocketPath(): string {
  const dir = mkdtempSync(join(tmpdir(), "sw-"));
  return join(dir, "s.sock");
}

export function startFakeUds(socketPath: string, responses: UdsResponse[]): FakeUds {
  if (existsSync(socketPath)) {
    try { unlinkSync(socketPath); } catch {}
  }

  const requests: UdsRecordedRequest[] = [];

  const handler = (req: IncomingMessage, res: ServerResponse) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      requests.push({
        method: req.method ?? "",
        url: req.url ?? "",
        headers: req.headers,
        body: Buffer.concat(chunks).toString("utf8"),
      });

      const next = responses.shift();
      if (!next) {
        res.statusCode = 500;
        res.setHeader("content-type", "text/plain");
        res.end("no more fake responses");
        return;
      }
      res.statusCode = next.status;
      res.setHeader("content-type", next.contentType ?? "application/json");
      if (next.body) res.end(next.body);
      else res.end();
    });
  };

  const server = createServer(handler);
  server.listen(socketPath);

  return {
    socketPath,
    requests,
    close: () =>
      new Promise<void>((resolve) => {
        server.close(() => {
          if (existsSync(socketPath)) {
            try { unlinkSync(socketPath); } catch {}
          }
          resolve();
        });
      }),
  };
}
