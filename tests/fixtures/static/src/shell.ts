import { header } from './header';
import { pages } from './router';

export function start(path: string) {
  document.body.innerHTML = header() + pages[path]();
}
