import { RowA, RowB } from './Panes';
// The split sits one component below the route.
export function Editor({ wide }: { wide: boolean }) {
  return <section>{wide ? <RowA /> : <RowB />}</section>;
}
