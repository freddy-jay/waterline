import { listBooks } from "../../lib/books";

export default async function Books() {
  const books = await listBooks();
  return <ul>{books.map((b) => <li key={b.id}>{b.title}</li>)}</ul>;
}
