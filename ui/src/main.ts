import './styles.css';
import 'uplot/dist/uPlot.min.css';

import { createApiClient } from './api';
import { createApp } from './app';

const root = document.querySelector<HTMLDivElement>('#app');
if (!root) {
  throw new Error('Missing #app root element');
}

const app = createApp(root, createApiClient());
void app.renderRoute(window.location.hash);
