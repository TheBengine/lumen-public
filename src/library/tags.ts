import type { TagCount } from "../lib/types";

export const MAX_TAG_LENGTH = 40;
const fold = (s: string) => s.toLowerCase();

/** The trimmed tag name, or null when it is empty or longer than 40 characters. */
export function normalizeTag(raw: string): string | null {
  const t = raw.trim();
  return t.length >= 1 && t.length <= MAX_TAG_LENGTH ? t : null;
}

/** Adds `name` unless a case-insensitive match exists; with `replace`, the match takes `name`'s spelling. */
export function withTag(tags: string[], name: string, replace = false): string[] {
  const i = tags.findIndex((t) => fold(t) === fold(name));
  if (i < 0) return [...tags, name];
  if (!replace || tags[i] === name) return tags;
  return tags.map((t, k) => (k === i ? name : t));
}

export const withoutTag = (tags: string[], name: string): string[] => tags.filter((t) => fold(t) !== fold(name));

/** Tags every target has, in the first target's spelling and order. */
export function commonTags(perTarget: string[][]): string[] {
  if (perTarget.length === 0) return [];
  const [first, ...rest] = perTarget;
  return first.filter((t) => rest.every((other) => other.some((o) => fold(o) === fold(t))));
}

/** Known tags containing `typed`, most used first, without those already shared by all targets. */
export function suggestTags(all: TagCount[], typed: string, common: string[], limit = 8): TagCount[] {
  const q = fold(typed.trim());
  return all
    .filter((t) => fold(t.name).includes(q) && !common.some((c) => fold(c) === fold(t.name)))
    .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name))
    .slice(0, limit);
}
