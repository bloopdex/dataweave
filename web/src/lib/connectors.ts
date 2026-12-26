import { useQuery } from "@tanstack/react-query";
import { get, type Connectors, type EngineInfo } from "./api";

/** Engines, capabilities, candidates and the tested matrix: one document, the same as `weftcheck connectors --json`. */
export function useConnectors() {
  return useQuery({ queryKey: ["connectors"], queryFn: () => get<Connectors>("/connectors"), staleTime: Infinity });
}

export function engineInfo(c: Connectors | undefined, name: string): EngineInfo | undefined {
  return c?.engines.find((e) => e.name === name);
}

export const isFile = (e: EngineInfo | undefined) => e?.addressing.kind === "file";

/** Redis and Valkey: keyspaces (key prefixes) instead of schemas and tables. */
export const isKeyValue = (e: EngineInfo | undefined) => e?.family === "key-value";

/** The URL placeholder for an engine: its scheme and default port, with a reader user. */
export function urlExample(e: EngineInfo | undefined): string {
  if (!e || e.addressing.kind !== "server") return "shop.db";
  const db = isKeyValue(e) ? "0" : "shop";
  return `${e.addressing.schemes[0]}reader@db.internal:${e.addressing.default_port}/${db}`;
}

/** `name = prefix` lines as an object; the server checks names, overlaps and the reserved `weftcheck:` prefix. */
export function parseKeyspaces(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    const eq = line.indexOf("=");
    if (eq < 0) throw new Error(`Keyspaces: "${line.trim()}" is not name = prefix`);
    out[line.slice(0, eq).trim()] = line.slice(eq + 1).trim();
  }
  return out;
}
