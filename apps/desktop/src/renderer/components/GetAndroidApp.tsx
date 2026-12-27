// The Android app for a phone that does not have it yet: scan a QR code, or let this PC install it by USB or
// wireless debugging. Shown at the first start, and under Devices afterwards.
import { useCallback, useEffect, useState } from 'react';
import type { AppState } from '../../shared/api.ts';
import { newer } from '../../shared/update.ts';
import type { Run } from '../App.tsx';
import { errorText } from '../format.ts';
import { mark, t } from '../i18n.ts';
import { Chip } from './Kit.tsx';
import { WirelessDebuggingCard } from './Kvm.tsx';

type Phone = Awaited<ReturnType<NonNullable<typeof window.meshdrop.androidPhones>>>[number];
type App = Awaited<ReturnType<NonNullable<typeof window.meshdrop.androidApp>>>;

/** Why androidInstall did not install (main/phone-install.ts, main/selfupdate.ts). */
const REASONS = [
  mark('The phone did not allow it. Tap Install on the phone when it asks. Xiaomi phones also need Developer options › Install via USB.'),
  mark('The phone has not enough free space.'),
  mark('This phone is too old: Reefora Drop needs Android 10 or newer.'),
  mark('The phone already has a newer version.'),
  mark('The phone has a Reefora Drop from another source. Uninstall it there first.'),
  mark('The phone is not connected any more.'),
  mark('The newest version has no Android app yet. Try again later.'),
  mark('Could not talk to the phone.'),
];

export function GetAndroidApp({ state, run }: { state: AppState; run: Run }) {
  const api = window.meshdrop;
  const [app, setApp] = useState<App>();
  const [phones, setPhones] = useState<Phone[]>([]);
  const [noAdb, setNoAdb] = useState('');
  const [way, setWay] = useState<'qr' | 'debug'>('qr');
  const [busy, setBusy] = useState<{ serial: string; percent: number }>();
  const [error, setError] = useState<{ serial: string; text: string }>();

  useEffect(() => void api.androidApp?.().then(setApp, () => undefined), [api]);
  useEffect(() => api.onAndroidInstallProgress?.((percent) => setBusy((b) => b && { ...b, percent })), [api]);
  const look = useCallback(
    () =>
      api.androidPhones!().then(
        (list) => {
          setPhones(list);
          setNoAdb('');
        },
        (e: unknown) => setNoAdb(errorText(e)),
      ),
    [api],
  );
  // a phone that is plugged in, or says yes to this PC, shows up by itself
  useEffect(() => {
    if (way !== 'debug' || busy || !api.androidPhones) return;
    let stopped = false;
    let next: ReturnType<typeof setTimeout>;
    const again = () => void look().finally(() => !stopped && (next = setTimeout(again, 3000)));
    again();
    return () => {
      stopped = true;
      clearTimeout(next);
    };
  }, [way, busy, look, api]);

  if (!api.androidApp) return null;
  const install = async (serial: string) => {
    setError(undefined);
    setBusy({ serial, percent: 0 });
    try {
      await api.androidInstall!(serial);
      await look();
    } catch (e) {
      const text = errorText(e);
      setError({ serial, text: REASONS.includes(text) ? t(text) : text });
    } finally {
      setBusy(undefined);
    }
  };
  return (
    <div className="rcard get-android">
      <div className="segmented" role="tablist">
        <button type="button" role="tab" aria-selected={way === 'qr'} className={way === 'qr' ? 'active' : ''} onClick={() => setWay('qr')}>
          {t('Scan QR code')}
        </button>
        <button type="button" role="tab" aria-selected={way === 'debug'} className={way === 'debug' ? 'active' : ''} onClick={() => setWay('debug')}>
          {t('Install from this PC')}
        </button>
      </div>
      {way === 'qr' && (
        <div className="get-android-qr">
          {app ? (
            <img className="qr" src={`data:image/svg+xml;base64,${btoa(app.qrSvg)}`} alt={t('QR code to download the Android app')} width={190} height={190} />
          ) : (
            <div className="qr get-android-wait" />
          )}
          <ol>
            <li>{t('Scan this code with the camera of your phone.')}</li>
            <li>{!app || app.version ? t('Open the link: the download starts.') : t('Open the link and download the file that ends in .apk.')}</li>
            <li>{t('Open the downloaded file and tap Install. If Android asks, allow your browser to install apps.')}</li>
            <li className="muted">{t('For Android 10 or newer.')}{app?.version ? ` ${t('Version {version}', { version: app.version })}` : ''}</li>
          </ol>
        </div>
      )}
      {way === 'debug' && (
        <>
          <p className="muted">
            {t('On the phone, turn on USB debugging (Settings › Developer options) and plug it in. No Developer options? Tap Build number seven times under About phone.')}{state.kvm ? ` ${t('Without a cable: pair it below by wireless debugging.')}` : ''}
          </p>
          {noAdb && <p className="error-text">{noAdb}</p>}
          {!noAdb && phones.length === 0 && <p role="status">{t('Waiting for a phone…')}</p>}
          <ul className="list">
            {phones.map((p) => (
              <li key={p.serial} className="get-android-phone">
                <div>
                  <strong>{p.model}</strong> <span className="muted">{p.wifi ? t('Wi-Fi') : t('USB')}</span>
                  {p.state === 'unauthorized' && <div className="muted">{t('On the phone, tap Allow on "Allow USB debugging?".')}</div>}
                  {error?.serial === p.serial && <div className="error-text" role="alert">{error.text}</div>}
                  {busy?.serial === p.serial && (
                    <div role="status">{busy.percent < 100 ? t('Downloading… {percent}%', { percent: busy.percent }) : t('Installing… Tap Install on the phone if it asks.')}</div>
                  )}
                </div>
                {p.state === 'device' &&
                  (p.version && !(app?.version && newer(app.version, p.version)) ? (
                    <Chip ok text={t('Installed')} />
                  ) : (
                    <button className="primary" disabled={!!busy} onClick={() => void install(p.serial)}>
                      {p.version ? t('Update') : t('Install')}
                    </button>
                  ))}
              </li>
            ))}
          </ul>
          <WirelessDebuggingCard state={state} run={run} />
        </>
      )}
    </div>
  );
}
