// Starts a real weftcheck-server (the release or debug binary from cargo) on a fresh data directory with two
// SQLite databases, and reads the one-time setup token from its output. Nothing is mocked.
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";

export const PORT = Number(process.env.WEFTCHECK_E2E_PORT ?? 18080);
const root = resolve(import.meta.dirname, "..", "..");
const STATE = join(import.meta.dirname, ".state.json");

function binary(): string {
  const exe = process.platform === "win32" ? ".exe" : "";
  for (const profile of ["release", "debug"]) {
    const p = join(root, "target", profile, `weftcheck-server${exe}`);
    if (existsSync(p)) return p;
  }
  throw new Error("build the server first: cargo build -p weftcheck-server");
}

function seed(dir: string) {
  const src = new DatabaseSync(join(dir, "shop.db"));
  src.exec("CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL, password_hash TEXT) STRICT;");
  const ins = src.prepare("INSERT INTO customers VALUES (?, ?, ?)");
  for (let i = 1; i <= 250; i++) ins.run(i, `Customer${i}@Example.COM`, `argon2-secret-${i}`);
  src.close();
  const dst = new DatabaseSync(join(dir, "warehouse.db"));
  dst.exec("CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL) STRICT;");
  dst.close();
}

let child: ChildProcess | undefined;

export default async function globalSetup() {
  const data = mkdtempSync(join(tmpdir(), "weftcheck-e2e-"));
  mkdirSync(join(data, "sqlite"));
  seed(join(data, "sqlite"));
  child = spawn(binary(), ["serve", "--bind", `127.0.0.1:${PORT}`, "--data-dir", data, "--web-dir", join(root, "web", "dist")], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  const token = await new Promise<string>((ok, fail) => {
    let out = "";
    const timer = setTimeout(() => fail(new Error(`no setup token within 30 s:\n${out}`)), 30_000);
    const read = (b: Buffer) => {
      out += b.toString();
      const m = /setup token:\s+([0-9a-f]{64})/.exec(out);
      if (m?.[1]) {
        clearTimeout(timer);
        ok(m[1]);
      }
    };
    child!.stderr!.on("data", read);
    child!.stdout!.on("data", read);
    child!.on("exit", (code) => fail(new Error(`server exited with ${code}:\n${out}`)));
  });
  writeFileSync(STATE, JSON.stringify({ token, data }));
  return async () => {
    child?.kill();
    await new Promise((r) => setTimeout(r, 500));
    rmSync(data, { recursive: true, force: true });
    rmSync(STATE, { force: true });
  };
}

export function state(): { token: string; data: string } {
  return JSON.parse(readFileSync(STATE, "utf8")) as { token: string; data: string };
}
