import { expect, it } from "vitest";
import { queueOrder } from "./useSoundQueue";

it("follows Rust's order, keeps the last one while a new one is asked for, else the listing", () => {
  const sounds = ["a", "b", "c"];
  const order = { of: sounds, mode: "folder", paths: ["c", "a", "b"] };
  expect(queueOrder(order, sounds, "folder", "a")).toEqual(["c", "a", "b"]);
  // The list changed (a sound added): the last order until Rust answers.
  const more = ["a", "b", "c", "d"];
  expect(queueOrder(order, more, "folder", "a")).toEqual(["c", "a", "b"]);
  // Another folder, another mode, or nothing yet: the listing.
  expect(queueOrder(order, ["x", "y"], "folder", "x")).toEqual(["x", "y"]);
  expect(queueOrder(order, sounds, "shuffle:1", "a")).toEqual(sounds);
  expect(queueOrder(null, sounds, "folder", "a")).toEqual(sounds);
});
