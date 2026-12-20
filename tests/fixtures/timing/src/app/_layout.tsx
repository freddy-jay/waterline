import { Platform } from 'react-native';
import { WebBanner } from '@/components/WebBanner';
export default function Root() { return <>{Platform.OS === 'web' ? <WebBanner /> : null}</>; }
