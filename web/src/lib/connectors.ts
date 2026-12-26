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

/** The URL placeholder for an engine: its scheme and default port, with a reader user. */
export function urlExample(e: EngineInfo | undefined): string {
  if (!e || e.addressing.kind !== "server") return "shop.db";
  return `${e.addressing.schemes[0]}reader@db.internal:${e.addressing.default_port}/shop`;
}
