import type { Post } from '@/types';
export function PostView({ post }: { post?: Post }) { return <article>{post?.title}</article>; }
