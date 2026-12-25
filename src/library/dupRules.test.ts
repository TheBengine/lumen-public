import { describe, expect, it } from "vitest";
import type { DupFile, DupGroup } from "../lib/api";
import type { FileMeta } from "../lib/types";
import { keeper, tickedFor } from "./dupRules";

const f = (path: string, bytes: number, modifiedMs: number): DupFile => ({
  path,
  name: path,
  folder: "C:/x",
  bytes,
  width: 10,
  height: 10,
  modifiedMs,
  identical: false,
});
// Rust's order: best first.
const group: DupGroup = { exact: false, files: [f("C:/x/best.jpg", 100, 2), f("C:/x/a/big.jpg", 300, 1), f("C:/x/new.jpg", 50, 9)] };
const none = new Map<string, FileMeta>();

describe("duplicate keep rules", () => {
  it("keeps the rule's pick and ticks the rest", () => {
    expect(keeper(group, "best", none).path).toBe("C:/x/best.jpg");
    expect(keeper(group, "largest", none).path).toBe("C:/x/a/big.jpg");
    expect(keeper(group, "newest", none).path).toBe("C:/x/new.jpg");
    expect(keeper(group, "oldest", none).path).toBe("C:/x/a/big.jpg");
    expect(keeper(group, "shortestPath", none).path).toBe("C:/x/new.jpg");
    expect([...tickedFor([group], "largest", none)].sort()).toEqual(["C:/x/best.jpg", "C:/x/new.jpg"]);
  });

  it("never ticks a rated or tagged copy, and keeps it over the rule's pick", () => {
    const meta = new Map<string, FileMeta>([["C:/x/new.jpg", { stars: 4, rejected: false, tags: [] }]]);
    expect(keeper(group, "best", meta).path).toBe("C:/x/new.jpg");
    expect([...tickedFor([group], "best", meta)].sort()).toEqual(["C:/x/a/big.jpg", "C:/x/best.jpg"]);
    const two = new Map<string, FileMeta>([
      ["C:/x/new.jpg", { stars: 0, rejected: false, tags: ["kids"] }],
      ["C:/x/best.jpg", { stars: 2, rejected: false, tags: [] }],
    ]);
    expect([...tickedFor([group], "largest", two)]).toEqual(["C:/x/a/big.jpg"]);
  });
});
