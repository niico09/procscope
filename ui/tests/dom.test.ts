import { describe, expect, it } from 'vitest';
import { node, renderErrorBanner } from '../src/lib/dom';

describe('node', () => {
  it('creates the requested tag with a class and text', () => {
    const button = node('button', 'primary', 'Save');

    expect(button).toBeInstanceOf(HTMLButtonElement);
    expect(button.tagName).toBe('BUTTON');
    expect(button.className).toBe('primary');
    expect(button.textContent).toBe('Save');
  });

  it('omits class and text when they are not provided', () => {
    const span = node('span');

    expect(span).toBeInstanceOf(HTMLSpanElement);
    expect(span.hasAttribute('class')).toBe(false);
    expect(span.textContent).toBe('');
  });
});

describe('renderErrorBanner', () => {
  it('replaces existing children with an alert containing an Error message', () => {
    const container = document.createElement('div');
    container.append(node('p', 'old', 'stale content'));

    const banner = renderErrorBanner(container, new Error('request failed'));

    expect(banner).toBeInstanceOf(HTMLDivElement);
    expect(banner.className).toBe('error-banner');
    expect(banner.getAttribute('role')).toBe('alert');
    expect(banner.textContent).toBe('request failed');
    expect(container.children).toHaveLength(1);
    expect(container.firstElementChild).toBe(banner);
  });

  it('renders a plain-string error message', () => {
    const container = document.createElement('div');

    const banner = renderErrorBanner(container, 'plain failure');

    expect(banner.textContent).toBe('plain failure');
    expect(banner.getAttribute('role')).toBe('alert');
  });
});
