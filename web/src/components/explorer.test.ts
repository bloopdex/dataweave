import { describe, expect, it } from "vitest";
import type { SchemaColumn, SchemaTable } from "../lib/api";
import { schemaPath } from "../lib/api";
import { pageLabel } from "./SchemaExplorer";
import { initialChoices, required, targetRequest } from "./ColumnMapper";

const col = (name: string, over: Partial<SchemaColumn> = {}): SchemaColumn => ({ name, type: "Text", native: "text", nullable: true, default: null, identity: false, generated: false, ...over });
const table = (name: string, columns: SchemaColumn[]): SchemaTable => ({ name, primary_key: ["id"], uniques: [], estimated_rows: null, columns, foreign_keys: [] });

describe("schema explorer", () => {
  it("labels pages from the server's counts", () => {
    expect(pageLabel({ offset: 0, matched: 40, total: 40, tables: Array(25) })).toBe("1–25 of 40 tables");
    expect(pageLabel({ offset: 25, matched: 30, total: 120, tables: Array(5) })).toBe("26–30 of 30 matching (120 tables)");
    expect(pageLabel({ offset: 0, matched: 0, total: 7, tables: [] })).toBe("No table matches (7 in all)");
  });
  it("encodes the search", () => {
    expect(schemaPath(3, "a b&c", 25, 25)).toBe("/connections/3/schema?q=a+b%26c&offset=25&limit=25");
  });
});

describe("column mapper", () => {
  const dst = table("customers", [col("id", { nullable: false }), col("email", { nullable: false }), col("created", { nullable: false, default: "now()" }), col("full", { generated: true })]);
  const src = table("people", [col("id"), col("email"), col("password_hash")]);

  it("marks only columns that must get a value", () => {
    expect(dst.columns.filter(required).map((c) => c.name)).toEqual(["id", "email"]);
  });

  it("starts from same-name columns and never maps generated ones", () => {
    expect(initialChoices(dst, src)).toEqual({
      id: { kind: "column", column: "id", fn: "" },
      email: { kind: "column", column: "email", fn: "" },
      created: { kind: "none" },
    });
  });

  it("sends functions and ignores unread source columns", () => {
    const ch = { ...initialChoices(dst, src), email: { kind: "column" as const, column: "email", fn: "lower" } };
    expect(targetRequest("version = 1", dst, src, ch)).toEqual({
      body: "version = 1",
      table: "customers",
      from: "people",
      columns: [{ name: "id", column: "id" }, { name: "email", column: "email", function: "lower" }],
      ignore: ["password_hash"],
    });
  });

  it("does not ignore a column an expression names", () => {
    const extra = table("people", [...src.columns, col("notes")]);
    const ch = { ...initialChoices(dst, extra), created: { kind: "expression" as const, text: "timestamp(password_hash)" } };
    const r = targetRequest("", dst, extra, ch);
    expect(r.ignore).toEqual(["notes"]);
    expect(r.columns).toContainEqual({ name: "created", expression: "timestamp(password_hash)" });
  });
});
