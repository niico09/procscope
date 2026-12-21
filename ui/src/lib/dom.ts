export function node<K extends keyof HTMLElementTagNameMap>(
  tagName: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tagName);
  if (className !== undefined) {
    element.className = className;
  }
  if (text !== undefined) {
    element.textContent = text;
  }
  return element;
}

export function renderErrorBanner(container: HTMLElement, error: unknown): HTMLElement {
  const message = error instanceof Error ? error.message : String(error);
  const banner = node('div', 'error-banner', message);
  banner.setAttribute('role', 'alert');
  container.replaceChildren(banner);
  return banner;
}
