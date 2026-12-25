/** "1 h 12 min left", "8 min left": what is left of a film, in whole minutes (at least one). */
export function timeLeft(position: number, duration: number): string {
  const minutes = Math.max(1, Math.round((duration - position) / 60));
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return `${[h > 0 ? `${h} h` : "", m > 0 ? `${m} min` : ""].filter(Boolean).join(" ")} left`;
}
