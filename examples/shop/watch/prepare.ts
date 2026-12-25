/** What a script does before it opens the page, such as signing in. */
export async function prepare() {
  for (let i = 0; i < 2; i++) await fetch('http://127.0.0.1:4173/api/shop');
}
