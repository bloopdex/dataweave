import { describe, expect, it } from "vitest";
import { parseKeyspaces } from "./connectors";

describe("parseKeyspaces", () => {
  it("reads name = prefix lines, keeping = and spaces inside prefixes", () => {
    expect(parseKeyspaces("sessions = session:\n\n users=user:a=b \nall =")).toEqual({ sessions: "session:", users: "user:a=b", all: "" });
  });
  it("refuses a line without =", () => {
    expect(() => parseKeyspaces("sessions")).toThrow(/name = prefix/);
  });
});
