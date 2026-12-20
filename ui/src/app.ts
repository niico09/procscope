import type { ApiClient } from './api';
import type { AppContext } from './appContext';
import { renderErrorBanner } from './lib/dom';
import { parseRoute, routeToHash, type Route } from './router';
import { mountComparator } from './views/comparator';
import { mountSessionDetail } from './views/sessionDetail';
import { mountSessionList } from './views/sessionList';

interface Shell {
  view: HTMLElement;
  navLinks: Record<'sessions' | 'compare', HTMLAnchorElement>;
}

export interface AppController {
  renderRoute(hash?: string): Promise<void>;
  destroy(): void;
}

function buildShell(root: HTMLElement): Shell {
  const shell = document.createElement('div');
  shell.className = 'app';

  const header = document.createElement('header');
  header.className = 'app-header';

  const brand = document.createElement('a');
  brand.className = 'brand';
  brand.href = '#/';
  brand.innerHTML = 'procscope<span class="brand-tag">dashboard</span>';

  const nav = document.createElement('nav');
  nav.className = 'app-nav';
  nav.setAttribute('aria-label', 'Main navigation');

  const sessionsLink = document.createElement('a');
  sessionsLink.href = '#/';
  sessionsLink.textContent = 'Sessions';

  const compareLink = document.createElement('a');
  compareLink.href = '#/compare';
  compareLink.textContent = 'Compare';

  nav.append(sessionsLink, compareLink);
  header.append(brand, nav);

  const main = document.createElement('main');
  main.className = 'app-main';
  const view = document.createElement('div');
  view.id = 'view';
  main.append(view);

  const footer = document.createElement('footer');
  footer.className = 'app-footer';
  footer.textContent = 'procscope local dashboard · read-only view of recorded sessions';

  shell.append(header, main, footer);
  root.replaceChildren(shell);

  return {
    view,
    navLinks: { sessions: sessionsLink, compare: compareLink },
  };
}

function updateNav(shell: Shell, route: Route): void {
  shell.navLinks.sessions.removeAttribute('aria-current');
  shell.navLinks.compare.removeAttribute('aria-current');
  const section = route.name === 'compare' ? 'compare' : 'sessions';
  shell.navLinks[section].setAttribute('aria-current', 'page');
}

export function createApp(root: HTMLElement, api: ApiClient): AppController {
  const shell = buildShell(root);
  const context: AppContext = {
    api,
    navigate: (route) => {
      const hash = routeToHash(route);
      if (window.location.hash !== hash) {
        window.location.hash = hash;
      }
    },
  };

  let cleanup: (() => void) | null = null;
  let mountSequence = 0;
  let currentRouteController: AbortController | null = null;

  const renderRoute = async (hash = window.location.hash): Promise<void> => {
    const sequence = ++mountSequence;
    const routeController = new AbortController();
    currentRouteController?.abort();
    currentRouteController = routeController;

    const route = parseRoute(hash);
    updateNav(shell, route);

    cleanup?.();
    cleanup = null;
    shell.view.replaceChildren();

    // Each route renders into its own host. A superseded mount can only write
    // into its detached host, so it can never overwrite the current view.
    const routeHost = document.createElement('div');
    routeHost.dataset.routeSequence = String(sequence);
    shell.view.append(routeHost);

    let mountPromise: Promise<() => void>;
    if (route.name === 'detail') {
      mountPromise = mountSessionDetail(routeHost, context, route.runId, routeController.signal);
    } else if (route.name === 'compare') {
      mountPromise = mountComparator(
        routeHost,
        context,
        { a: route.a, b: route.b },
        routeController.signal,
      );
    } else {
      mountPromise = mountSessionList(routeHost, context, routeController.signal);
    }

    try {
      const nextCleanup = await mountPromise;
      if (sequence !== mountSequence) {
        nextCleanup();
        routeHost.remove();
        return;
      }
      cleanup = nextCleanup;
    } catch (error) {
      if (sequence === mountSequence) {
        renderErrorBanner(routeHost, error);
      }
    }
  };

  const onHashChange = (): void => {
    void renderRoute(window.location.hash);
  };
  window.addEventListener('hashchange', onHashChange);

  return {
    renderRoute,
    destroy: () => {
      window.removeEventListener('hashchange', onHashChange);
      currentRouteController?.abort();
      cleanup?.();
      cleanup = null;
      shell.view.replaceChildren();
      root.replaceChildren();
    },
  };
}
