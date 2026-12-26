import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, get, onAuthProblem, post, setCsrf } from "./api";

function reply(status: number, body?: unknown) {
  return vi.fn(async () => new Response(body === undefined ? null : JSON.stringify(body), { status }));
}

afterEach(() => {
  vi.unstubAllGlobals();
  setCsrf(null);
});

describe("api", () => {
  it("sends the CSRF token on unsafe methods only", async () => {
    const f = reply(200, { ok: true });
    vi.stubGlobal("fetch", f);
    setCsrf("tok");
    await get("/x");
    await post("/y", { a: 1 });
    const headers = (i: number) => (f.mock.calls[i] as unknown as [string, RequestInit])[1].headers as Record<string, string>;
    expect(headers(0)["X-CSRF-Token"]).toBeUndefined();
    expect(headers(1)["X-CSRF-Token"]).toBe("tok");
    expect((f.mock.calls[1] as unknown as [string])[0]).toBe("/api/v1/y");
  });

  it("turns the error envelope into an ApiError with diagnostics", async () => {
    const diag = { severity: "error", code: "E100", message: "bad", hint: null, line: 3, column: 1 };
    vi.stubGlobal("fetch", reply(422, { error: { code: "invalid_spec", message: "the spec has errors", details: { diagnostics: [diag] } } }));
    const e = await get("/m").catch((x: unknown) => x);
    expect(e).toBeInstanceOf(ApiError);
    expect((e as ApiError).status).toBe(422);
    expect((e as ApiError).code).toBe("invalid_spec");
    expect((e as ApiError).diagnostics).toEqual([diag]);
  });

  it("reports a lost session to listeners, but not a failed sign-in", async () => {
    const seen: string[] = [];
    const off = onAuthProblem((e) => seen.push(e.code));
    vi.stubGlobal("fetch", reply(401, { error: { code: "unauthenticated", message: "sign in" } }));
    await get("/connections").catch(() => {});
    await post("/auth/login", {}).catch(() => {});
    off();
    await get("/connections").catch(() => {});
    expect(seen).toEqual(["unauthenticated"]);
  });

  it("maps a network failure to a readable error", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("Failed to fetch"))));
    const e = (await get("/x").catch((x: unknown) => x)) as ApiError;
    expect(e.code).toBe("network");
  });
});
