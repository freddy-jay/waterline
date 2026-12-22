import { createRoot } from 'react-dom/client';

import { CheckoutScreen } from './screens/CheckoutScreen';

// Drawn after the page has loaded, as in an app that first reads its data: the checks must wait for it.
setTimeout(() => createRoot(document.getElementById('root')!).render(<CheckoutScreen />), 1000);
