import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { InstallJob, ServerApiClient, Versions } from '~/api/client';
import { ServicePanel } from '~/components/ServicePanel';
import { I18nProvider, MESSAGES } from '~/i18n/messages';
import { VersionsPage } from '~/pages/VersionsPage';

const t = MESSAGES.en;
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });

const RELEASES = {
  panel: 'v9.0.0',
  cores: [
    {
      tag: 'v2',
      prerelease: false,
      published: '2026-02-01T00:00:00Z',
      standard: 1024,
      noncommercial: 2048,
    },
    {
      tag: 'v1',
      prerelease: false,
      published: '2026-01-01T00:00:00Z',
      standard: 1024,
      noncommercial: null,
    },
  ],
};

function setup(first: Partial<Versions>) {
  const state: Versions = {
    panel: '0.2.0',
    current: null,
    previous: null,
    job: null,
    updateError: null,
    ...first,
  };
  const sent: Array<[string, unknown]> = [];
  let refusal: string | null = null;
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const { pathname } = new URL(String(input));
      if (init?.method === 'POST') {
        expect(new Headers(init.headers).get('X-Calibox-Panel')).toBe('1');
        sent.push([pathname, init.body ? JSON.parse(String(init.body)) : null]);
        return refusal ? json({ message: refusal }, 409) : new Response(null, { status: 202 });
      }
      return json(pathname === '/api/versions/list' ? RELEASES : state);
    }),
  );
  const onChanged = vi.fn(async () => {});
  render(
    <I18nProvider locale="en" setLocale={() => {}}>
      <VersionsPage
        client={new ServerApiClient('https://edge.example.com')}
        onChanged={onChanged}
      />
    </I18nProvider>,
  );
  return { state, sent, onChanged, refuse: (reason: string) => (refusal = reason) };
}

const job = (step: InstallJob['step'], more: Partial<InstallJob> = {}): InstallJob => ({
  what: 'core',
  tag: 'v2',
  step,
  received: 0,
  total: 0,
  message: null,
  ...more,
});

describe('Versions', () => {
  it('installs the first core at once and follows the installation to its end', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const { state, sent, onChanged } = setup({});
      const button = await screen.findByRole('button', { name: `${t.versions.install} v2` });
      await waitFor(() => expect(button).toBeEnabled());
      state.job = job('download', { received: 512, total: 1024 });
      fireEvent.click(button);
      await waitFor(() =>
        expect(sent).toEqual([['/api/versions/core', { tag: 'v2', edition: 'standard' }]]),
      );
      expect(await screen.findByRole('progressbar')).toHaveAttribute('value', '512');
      expect(button).toBeDisabled();
      expect(onChanged).not.toHaveBeenCalled();

      state.job = job('done');
      state.current = { tag: 'v2', edition: 'standard' };
      await act(() => vi.advanceTimersByTimeAsync(1100));
      expect(await screen.findByText(t.versions.inUse)).toBeInTheDocument();
      expect(onChanged).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('asks before it replaces a core or the panel, and shows why something failed', async () => {
    const { sent, refuse } = setup({
      current: { tag: 'v1', edition: 'standard' },
      previous: { tag: 'v0', edition: 'noncommercial' },
      job: job('failed', { message: 'the checksum is wrong' }),
    });
    expect(await screen.findByText(/the checksum is wrong/)).toBeInTheDocument();
    const press = async (name: RegExp) => {
      fireEvent.click(await screen.findByRole('button', { name }));
      const dialog = await screen.findByRole('dialog');
      fireEvent.click(within(dialog).getByRole('button', { name: t.confirm.confirm }));
    };
    await press(/Go back to v0 · with tsubasa/);
    await waitFor(() => expect(sent).toEqual([['/api/versions/rollback', null]]));

    refuse('another installation is running');
    await waitFor(() => expect(screen.getByRole('button', { name: /Update to/ })).toBeEnabled());
    await press(/Update to v9.0.0/);
    expect(await screen.findByRole('alert')).toHaveTextContent('another installation is running');
    expect(sent[1]).toEqual(['/api/versions/panel', { tag: 'v9.0.0' }]);

    fireEvent.change(screen.getByLabelText(t.versions.edition), {
      target: { value: 'noncommercial' },
    });
    expect(screen.queryByRole('button', { name: /install.* v1$/i })).toBeNull();
    expect(screen.getByRole('button', { name: `${t.versions.install} v2` })).toBeInTheDocument();
  });

  it('leads from the overview to the first installation', () => {
    const onInstall = vi.fn();
    render(
      <I18nProvider locale="en" setLocale={() => {}}>
        <ServicePanel
          client={new ServerApiClient('https://edge.example.com')}
          status={{
            panel: '0.2.0',
            installed: false,
            core: null,
            service: { state: 'inactive', enabled: false },
            error: null,
          }}
          onChanged={async () => {}}
          onInstall={onInstall}
        />
      </I18nProvider>,
    );
    expect(screen.getByRole('button', { name: t.service.start })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: t.service.install }));
    expect(onInstall).toHaveBeenCalled();
  });
});
