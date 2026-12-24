export async function twice(base) {
  await fetch(`${base}/setup`);
  await fetch(`${base}/setup`);
}
