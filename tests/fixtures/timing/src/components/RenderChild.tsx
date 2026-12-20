export function RenderChild({ go }: { go: () => void }) {
  go();
  return null;
}

export function PassChild({ go }: { go: () => void }) {
  return <RenderChild go={go} />;
}
