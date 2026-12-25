// A-B repeat: [ sets A, ] sets B, the part between plays over and over.

export interface AB {
  a: number | null;
  b: number | null;
}

export const NO_AB: AB = { a: null, b: null };

/** A at `t`; a B that would now come before A is dropped. */
export function setA(ab: AB, t: number): AB {
  return { a: t, b: ab.b !== null && ab.b > t ? ab.b : null };
}

/** B at `t` (A becomes the start when unset); a B at or before A is ignored. */
export function setB(ab: AB, t: number): AB {
  const a = ab.a ?? 0;
  return t > a ? { a, b: t } : ab;
}

/** Whether A and B both are set, so the part between loops. */
export const looping = (ab: AB) => ab.a !== null && ab.b !== null;

/** Where to jump when the playhead is at `t`: back to A once B is reached; null otherwise. */
export function loopTarget(ab: AB, t: number): number | null {
  if (ab.a === null || ab.b === null) return null;
  return t >= ab.b ? ab.a : null;
}
