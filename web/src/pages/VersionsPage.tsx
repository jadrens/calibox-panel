import { useCallback, useEffect, useId, useRef, useState } from 'react';

import {
  ApiHttpError,
  Edition,
  InstalledVersion,
  ReleaseList,
  ServerApiClient,
  Versions,
} from '~/api/client';
import { ConfirmDialog } from '~/components/ConfirmDialog';
import { useI18n } from '~/i18n/messages';
import { formatBytes } from '~/utils/format';

const NOTES = 'https://github.com/jadrens/calibox-core/releases/tag/';

type Pending =
  | { kind: 'install'; version: InstalledVersion }
  | { kind: 'rollback' }
  | { kind: 'panel'; tag: string };

/** Downloads, changes and restores the version of the core, and updates the panel. */
export function VersionsPage({
  client,
  onChanged,
}: {
  client: ServerApiClient;
  /** After every installation, and when the panel no longer answers. */
  onChanged: () => Promise<void>;
}) {
  const { t } = useI18n();
  const editionId = useId();
  const [versions, setVersions] = useState<Versions | null>(null);
  const [list, setList] = useState<ReleaseList | null>(null);
  const [loading, setLoading] = useState(false);
  const [edition, setEdition] = useState<Edition | null>(null);
  const [confirm, setConfirm] = useState<Pending | null>(null);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const wasBusy = useRef(false);

  const job = versions?.job ?? null;
  const running = job !== null && job.step !== 'done' && job.step !== 'failed';
  const busy = running || starting;
  const current = versions?.current ?? null;
  const previous = versions?.previous ?? null;
  const chosen = edition ?? current?.edition ?? 'standard';

  const refresh = useCallback(async () => {
    try {
      const next = await client.getVersions();
      setVersions(next);
      const now = next.job !== null && next.job.step !== 'done' && next.job.step !== 'failed';
      if (wasBusy.current && !now) await onChanged();
      wasBusy.current = now;
    } catch (err: unknown) {
      // The panel restarts after its own update, and then asks for the password again.
      if (err instanceof ApiHttpError) await onChanged();
    }
  }, [client, onChanged]);

  const loadList = useCallback(
    async (again: boolean) => {
      setLoading(true);
      setListError(null);
      try {
        setList(await client.getReleases(again));
      } catch (err: unknown) {
        setListError(err instanceof Error ? err.message : String(err));
      } finally {
        setLoading(false);
      }
    },
    [client],
  );

  useEffect(() => {
    void refresh();
    void loadList(false);
  }, [refresh, loadList]);

  useEffect(() => {
    const timer = setInterval(() => void refresh(), running ? 1000 : 5000);
    return () => clearInterval(timer);
  }, [refresh, running]);

  const run = async (what: Pending) => {
    setConfirm(null);
    setStarting(true);
    setError(null);
    try {
      if (what.kind === 'install') await client.installCore(what.version);
      else if (what.kind === 'rollback') await client.rollBack();
      else await client.updatePanel(what.tag);
      wasBusy.current = true;
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    }
    await refresh();
    setStarting(false);
  };

  const name = (version: InstalledVersion) =>
    version.edition === 'noncommercial'
      ? `${version.tag} · ${t.versions.noncommercialShort}`
      : version.tag;

  const same = (a: InstalledVersion | null, b: InstalledVersion) =>
    a !== null && a.tag === b.tag && a.edition === b.edition;

  const releases = (list?.cores ?? []).filter((release) => release[chosen] !== null);

  return (
    <div className="page-content">
      <div className="page-header">
        <h1 className="page-title">{t.versions.title}</h1>
      </div>

      {error ? (
        <div className="notice notice-danger" role="alert" style={{ whiteSpace: 'pre-wrap' }}>
          {error}
        </div>
      ) : null}
      {versions?.updateError ? (
        <div className="notice notice-danger">{versions.updateError}</div>
      ) : null}

      {job ? (
        <div
          className={`notice ${job.step === 'failed' ? 'notice-danger' : job.step === 'done' && !job.message ? 'notice-ok' : 'notice-warn'}`}
          role="status"
          style={{ whiteSpace: 'pre-wrap' }}
        >
          <strong>
            {job.what === 'core' ? 'calibox-core' : 'calibox-panel'} {job.tag}
          </strong>
          : {t.versions.steps[job.step]}
          {job.step === 'download' && job.received > 0
            ? ` ${formatBytes(job.received)}${job.total ? ` / ${formatBytes(job.total)}` : ''}`
            : null}
          {job.message ? `\n${job.message}` : null}
          {job.step === 'download' ? (
            <progress
              style={{ display: 'block', width: '100%', marginTop: 6 }}
              aria-label={t.versions.steps.download}
              max={job.total || 1}
              value={job.total ? job.received : undefined}
            />
          ) : null}
        </div>
      ) : null}

      <section className="panel" aria-labelledby="installed-heading">
        <div className="panel-header">
          <span id="installed-heading">{t.versions.installed}</span>
        </div>
        <div className="panel-body">
          <div className="toolbar-row" style={{ alignItems: 'center' }}>
            <span>calibox-core</span>
            <span className="mono">{current ? name(current) : t.versions.none}</span>
            {previous ? (
              <button
                type="button"
                className="btn btn-sm"
                disabled={busy}
                onClick={() => setConfirm({ kind: 'rollback' })}
              >
                {t.versions.rollback} {name(previous)}
              </button>
            ) : null}
          </div>
          <div className="toolbar-row" style={{ alignItems: 'center' }}>
            <span>calibox-panel</span>
            <span className="mono">{versions?.panel ?? '—'}</span>
            {list?.panel ? (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={busy}
                onClick={() => setConfirm({ kind: 'panel', tag: list.panel! })}
              >
                {t.versions.updateTo} {list.panel}
              </button>
            ) : null}
          </div>
        </div>
      </section>

      <section className="panel panel-embedded-cards" aria-labelledby="releases-heading">
        <div className="panel-header">
          <span id="releases-heading">{t.versions.available}</span>
          <button
            type="button"
            className="btn btn-sm"
            disabled={loading}
            onClick={() => void loadList(true)}
          >
            {loading ? t.versions.loading : t.header.refresh}
          </button>
        </div>
        <div className="panel-body">
          <div className="form-field">
            <label htmlFor={editionId} className="form-label">
              {t.versions.edition}
            </label>
            <select
              id={editionId}
              className="select"
              value={chosen}
              onChange={(e) => setEdition(e.target.value as Edition)}
            >
              <option value="standard">{t.versions.standard}</option>
              <option value="noncommercial">{t.versions.noncommercial}</option>
            </select>
          </div>
          {listError ? (
            <div className="notice notice-danger" role="alert">
              {listError}
            </div>
          ) : null}
          {list && releases.length === 0 ? <span>{t.versions.empty}</span> : null}
        </div>
        {releases.length > 0 ? (
          <div className="table-wrap">
            <table className="data-table data-table-cards">
              <thead>
                <tr>
                  <th>{t.versions.colVersion}</th>
                  <th>{t.versions.colDate}</th>
                  <th>{t.versions.colSize}</th>
                  <th>{t.versions.colAction}</th>
                </tr>
              </thead>
              <tbody>
                {releases.map((release) => {
                  const version = { tag: release.tag, edition: chosen };
                  const installed = same(current, version);
                  return (
                    <tr key={release.tag}>
                      <td
                        className="mono card-cell-title card-cell-title-labeled"
                        data-label={t.versions.colVersion}
                      >
                        <a href={NOTES + release.tag} target="_blank" rel="noreferrer">
                          {release.tag}
                        </a>{' '}
                        {installed ? (
                          <span className="badge badge-ok">{t.versions.inUse}</span>
                        ) : null}
                      </td>
                      <td data-label={t.versions.colDate}>
                        {release.published ? new Date(release.published).toLocaleDateString() : '—'}
                      </td>
                      <td data-label={t.versions.colSize}>{formatBytes(release[chosen])}</td>
                      <td data-label={t.versions.colAction}>
                        <button
                          type="button"
                          className={`btn btn-sm ${installed ? '' : 'btn-primary'}`}
                          aria-label={`${installed ? t.versions.reinstall : t.versions.install} ${release.tag}`}
                          disabled={busy || versions === null}
                          onClick={() => {
                            const next: Pending = { kind: 'install', version };
                            if (current) setConfirm(next);
                            else void run(next);
                          }}
                        >
                          {installed ? t.versions.reinstall : t.versions.install}
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        ) : null}
      </section>

      {confirm ? (
        <ConfirmDialog
          title={
            confirm.kind === 'install'
              ? `${t.versions.install} ${name(confirm.version)}`
              : confirm.kind === 'rollback'
                ? `${t.versions.rollback} ${previous ? name(previous) : ''}`
                : `${t.versions.updateTo} ${confirm.tag}`
          }
          message={confirm.kind === 'panel' ? t.versions.confirmPanel : t.versions.confirmCore}
          danger={false}
          onCancel={() => setConfirm(null)}
          onConfirm={() => void run(confirm)}
        />
      ) : null}
    </div>
  );
}
