export function LaterChild({ go, extra: more }: { go: () => void; extra?: () => void }) {
  return <button onPress={go} onLongPress={() => more?.()} />;
}

export function PropsChild(props: { go: () => void }) {
  return <button onPress={() => props.go()} />;
}
