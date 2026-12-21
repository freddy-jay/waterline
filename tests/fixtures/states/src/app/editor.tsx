import { useWide } from '@/hooks/useWide';
import { Editor } from '@/components/Editor';

export default function EditorScreen() {
  const wide = useWide();
  return <Editor wide={wide} />;
}
