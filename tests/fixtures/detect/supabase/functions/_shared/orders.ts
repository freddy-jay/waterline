export async function markPaid(db: any, id: string) {
  return db.rpc("mark_paid", { p_order: id });
}
