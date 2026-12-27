// The pop-up for a new version. It opens by itself, once a day at most, and never on top of another window.
import { useEffect, useRef, useState } from 'react';
import { checkUpdate, dailyCheck, setDailyCheck, skipVersion, type Offer } from '../../shared/update.ts';
import type { Run } from '../App.tsx';
import { errorText } from '../format.ts';
import { mark, t } from '../i18n.ts';
import { Group, Row, Switch } from './Kit.tsx';

const FOUND = 'md-update-found';
const WINDOWS = /Windows NT/.test(navigator.userAgent);
/** Why updateInstall did not install (shared/update.ts, main/selfupdate.ts, Updates.java). */
const REASONS = [
  mark('Files are being sent or received. Update when that is finished.'),
  mark('A folder sync or photo backup is running. Update when that is finished.'),
  mark('Google Drive is transferring files. Wait for it or pause it, then update.'),
  mark('The update was cancelled.'),
  mark('The download does not match its checksum, so it was not installed.'),
];
const reason = (e: unknown): string => (REASONS.includes(errorText(e)) ? t(errorText(e)) : errorText(e));
const TEST = new URLSearchParams(location.search).has('test');
const check = (asked: boolean) =>
  checkUpdate({ asked, current: __APP_VERSION__, store: localStorage, latest: () => window.meshdrop.updateLatest!() });

/** Like a click on a link: the system's browser opens it. */
function openPage(url: string): void {
  const a = document.createElement('a');
  a.href = url;
  a.target = '_blank';
  a.rel = 'noreferrer';
  a.click();
}

export function UpdateOffer({ ready }: { ready: boolean }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const later = useRef<HTMLButtonElement>(null);
  const [offer, setOffer] = useState<(Offer & { asked?: boolean }) | null>(null);
  const [step, setStep] = useState<'offer' | 'busy' | 'done'>('offer');
  const [percent, setPercent] = useState(0);
  const [error, setError] = useState('');

  useEffect(() => window.meshdrop.onUpdateProgress?.(setPercent), []);
  useEffect(() => {
    if (!window.meshdrop.updateLatest) return;
    const show = (o: Offer & { asked?: boolean }) => {
      if (dialog.current?.open) return; // being read or installed
      setStep('offer');
      setError('');
      setOffer(o);
    };
    const found = (e: Event) => show((e as CustomEvent<Offer>).detail);
    window.addEventListener(FOUND, found);
    // the app may run for weeks: ask again every hour whether a day has passed
    const daily = () => void check(false).then((o) => o && show(o), () => undefined);
    const first = TEST ? undefined : setTimeout(daily, 5000);
    const next = TEST ? undefined : setInterval(daily, 3_600_000);
    return () => {
      window.removeEventListener(FOUND, found);
      clearTimeout(first);
      clearInterval(next);
    };
  }, []);

  // after the welcome, What's new, the settings window or a question
  useEffect(() => {
    if (!offer || !ready) return;
    const open = () => {
      if (!offer.asked && document.querySelector('dialog[open], .modal-backdrop, .setwin')) return;
      clearInterval(wait);
      if (!dialog.current || dialog.current.open) return;
      dialog.current.showModal();
      later.current?.focus(); // an Enter meant for the page must not skip or install anything
    };
    const wait = setInterval(open, 1000);
    open();
    return () => clearInterval(wait);
  }, [offer, ready]);

  if (!offer) return null;
  const close = () => dialog.current?.close();
  const go = async () => {
    if (step === 'done') return close();
    if (!offer.install) {
      openPage(offer.page);
      return close();
    }
    setStep('busy');
    setPercent(0);
    setError('');
    try {
      await window.meshdrop.updateInstall!();
      setStep('done');
    } catch (e) {
      setError(reason(e));
      setStep('offer');
    }
  };
  return (
    <dialog
      ref={dialog}
      className="modal release-dialog update-dialog"
      aria-labelledby="update-title"
      onCancel={(e) => step === 'busy' && e.preventDefault()}
      // the event comes late, and Check now may have opened the window again by then
      onClose={(e) => !e.currentTarget.open && setOffer(null)}
    >
      <h2 id="update-title">{t('Reefora Drop {version} is available', { version: offer.version })}</h2>
      <p className="muted">{t('You have {version}.', { version: __APP_VERSION__ })}</p>
      {offer.notes.length > 0 && (
        <ul>
          {offer.notes.map((n, i) => (
            <li key={i}>{n}</li>
          ))}
        </ul>
      )}
      <div role="status">
        {step === 'busy' && <p>{percent < 100 ? t('Downloading… {percent}%', { percent }) : t('Installing…')}</p>}
        {step === 'done' && (
          <p>{WINDOWS ? t('Reefora Drop closes now and opens again when the new version is installed.') : t('The update is installed. Reefora Drop restarts by itself in a few seconds.')}</p>
        )}
      </div>
      {step === 'busy' && <progress className="update-progress" max={100} {...(percent < 100 ? { value: percent } : {})} aria-label={t('Update')} />}
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="row">
        {step !== 'done' && (
          <>
            <button type="button" disabled={step === 'busy'} onClick={() => { skipVersion(localStorage, offer.version); close(); }}>
              {t('Skip this version')}
            </button>
            <button ref={later} type="button" disabled={step === 'busy'} onClick={close}>{t('Later')}</button>
          </>
        )}
        <button type="button" className="primary" disabled={step === 'busy'} onClick={() => void go()}>
          {step === 'done' ? t('Close') : offer.install ? t('Update') : t('Open download page')}
        </button>
      </div>
    </dialog>
  );
}

/** Settings › General: the daily check and Check now. */
export function UpdateSettings({ run }: { run: Run }) {
  const [on, setOn] = useState(() => dailyCheck(localStorage));
  const [busy, setBusy] = useState(false);
  if (!window.meshdrop.updateLatest) return null;
  const now = async () => {
    setBusy(true);
    await run(async () => {
      const offer = await check(true).catch(() => {
        throw new Error(t('Could not check for a new version. Try again later.'));
      });
      if (!offer) return t('Reefora Drop is up to date.');
      window.dispatchEvent(new CustomEvent(FOUND, { detail: { ...offer, asked: true } }));
    });
    setBusy(false);
  };
  return (
    <Group title={mark('Updates')}>
      <Row label={mark('Check for new versions')} hint={t('Once a day; a new version installs only when you press Update')} asLabel>
        <Switch
          checked={on}
          onChange={(v) => {
            setDailyCheck(localStorage, v);
            setOn(v);
          }}
        />
      </Row>
      <Row label={mark('Installed version')} hint={__APP_VERSION__}>
        <button type="button" disabled={busy} onClick={() => void now()}>{busy ? t('Checking…') : t('Check now')}</button>
      </Row>
    </Group>
  );
}
