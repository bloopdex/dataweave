import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router";
import type { Connectors, EngineInfo } from "../lib/api";
import { Ecosystem, ecosystemCounts, matches } from "./Ecosystem";
import { unmet } from "./Advisor";

const engine = (name: string, family: string, source: EngineInfo["source"], destination: EngineInfo["destination"]): EngineInfo => ({
  name,
  display: name.toUpperCase(),
  family,
  connector: `weftcheck-${name}`,
  connector_version: "3.0.0",
  tested_versions: "1",
  source,
  destination,
  addressing: { kind: "file" },
  auth: [],
  capabilities: {},
  privileges: { source: "", destination: "" },
  mapping: null,
  limitations: name === "kv" ? ["keys only"] : [],
});

const DOC: Connectors = {
  format: "weftcheck.connectors/v1",
  version: "3.0.0",
  sources: ["pg", "kv"],
  destinations: ["pg", "lite", "kv"],
  engines: [engine("pg", "relational", "supported", "supported"), engine("lite", "relational", "unsupported", "supported"), engine("kv", "key-value", "supported with limitations", "supported with limitations")],
  candidates: [{ name: "yb", display: "YB", family: "relational", status: "evaluated, deferred", reason: "ADR-013" }],
  paths: [
    { source: "pg", destination: "pg", status: "supported", evidence: "t", notes: [] },
    { source: "pg", destination: "lite", status: "supported", evidence: "t", notes: [] },
    { source: "kv", destination: "kv", status: "supported with limitations", evidence: "t", notes: [] },
  ],
};

afterEach(() => vi.unstubAllGlobals());

describe("ecosystem counts", () => {
  it("counts only what the document lists", () => {
    expect(ecosystemCounts(DOC)).toEqual({ engines: 3, sources: 2, destinations: 3, paths: 3, limitedPaths: 1, candidates: { "evaluated, deferred": 1 } });
  });
  it("searches names and families, and filters by family", () => {
    const pg = DOC.engines[0]!;
    expect(matches(pg, " Relat", "")).toBe(true);
    expect(matches(pg, "", "key-value")).toBe(false);
    expect(matches(pg, "PG", "relational")).toBe(true);
    expect(matches(pg, "mongo", "")).toBe(false);
  });
});

describe("Ecosystem page", () => {
  it("renders the backend document and filters it", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify(DOC), { status: 200, headers: { "content-type": "application/json" } })));
    render(
      <QueryClientProvider client={new QueryClient()}>
        <MemoryRouter>
          <Ecosystem />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    expect(await screen.findByText("Available engines (3 of 3)")).toBeInTheDocument();
    const matrix = screen.getByRole("region", { name: "Compatibility matrix" });
    expect(within(matrix).getByRole("link", { name: /^kv to kv: ?limited$/ })).toHaveAttribute("href", "/advisor?source=kv&destination=kv");
    expect(within(matrix).getByRole("link", { name: "lite to pg: refused" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "1 documented" })).toHaveAttribute("href", "/ecosystem/kv#limitations");
    fireEvent.change(screen.getByLabelText("Family"), { target: { value: "key-value" } });
    expect(screen.getByText("Available engines (1 of 3)")).toBeInTheDocument();
    expect(screen.getByText("Not available (0 of 1)")).toBeInTheDocument();
  });
});

describe("advisor requirements", () => {
  it("reports every required topic the server does not mark kept", () => {
    const guarantees = [
      { topic: "Resume", level: "kept" as const, text: "" },
      { topic: "Atomic batches", level: "limited" as const, text: "" },
      { topic: "Invariants", level: "lost" as const, text: "" },
    ];
    expect(unmet({ guarantees }, ["Resume", "Atomic batches", "Invariants"])).toEqual(["Atomic batches", "Invariants"]);
    expect(unmet({ guarantees }, ["Resume"])).toEqual([]);
  });
});
