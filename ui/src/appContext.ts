import type { ApiClient } from './api';
import type { Route } from './router';

export interface AppContext {
  api: ApiClient;
  navigate: (route: Route) => void;
}
