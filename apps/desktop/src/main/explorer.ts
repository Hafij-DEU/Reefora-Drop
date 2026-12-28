// Paired devices and Google Drive as folders in Windows' Explorer, through reefora-drop-helper files (Windows' Cloud
// Files, what OneDrive uses). It reads from the app's WebDAV servers on 127.0.0.1; see native/win-helper/src/files.rs.
import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync } from 'node:fs';
import { createInterface } from 'node:readline';

export type ExplorerAsk =
  | { op: 'put'; path: string[]; file: string }
  | { op: 'mkdir' | 'delete'; path: string[] }
  | { op: 'move'; path: string[]; to: string[] };

export interface ExplorerOptions {
  helper: string;
  /** Where the folder is, its id among the app's folders, its name in Explorer's list, and "file,number" of its icon. */
  root: string;
  id: string;
  title: string;
  icon: string;
  /** The WebDAV address (http://127.0.0.1:…/). */
  url: () => Promise<string>;
  /** Does the changes; without it they go over WebDAV. */
  ask?: (what: ExplorerAsk) => Promise<void>;
  /** A file could not be sent for a while. */
  onFailed?: (name: string, why: string) => void;
}

const START_MS = 20_000;

export class ExplorerFolder {
  readonly #o: ExplorerOptions;
  #proc: ChildProcess | null = null;
  #starting: Promise<void> | null = null;

  constructor(o: ExplorerOptions) {
    this.#o = o;
  }

  get root(): string {
    return this.#o.root;
  }

  get running(): boolean {
    return this.#proc !== null;
  }

  /** It was shown before: the folder is there until it is removed. */
  get wanted(): boolean {
    return existsSync(this.#o.root);
  }

  /** Shows the folder (once); resolves when Explorer can open it. */
  start(): Promise<void> {
    if (this.#proc && !this.#starting) return Promise.resolve();
    this.#starting ??= this.#start().finally(() => (this.#starting = null));
    return this.#starting;
  }

  async #start(): Promise<void> {
    const url = await this.#o.url();
    const { helper, root, id, title, icon, ask } = this.#o;
    const p = spawn(helper, ['files', root, id, title, icon, ...(ask ? ['--ask'] : [])], { stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true });
    this.#proc = p;
    const say = (m: unknown) => void p.stdin!.write(JSON.stringify(m) + '\n');
    p.stdin!.on('error', () => undefined);
    await new Promise<void>((ok, bad) => {
      const timer = setTimeout(() => (p.kill(), bad(new Error('Explorer did not answer.'))), START_MS);
      const end = (e?: Error) => (clearTimeout(timer), e ? bad(e) : ok());
      p.once('error', (e) => end(e));
      p.once('exit', () => {
        if (this.#proc === p) this.#proc = null;
        end(new Error('The folder in Explorer stopped.'));
      });
      createInterface({ input: p.stdout! }).on('line', (line) => {
        let m: { ready?: boolean; error?: string; failed?: string; why?: string; id?: number } & Partial<ExplorerAsk>;
        try {
          m = JSON.parse(line) as typeof m;
        } catch {
          return;
        }
        if (m.ready) end();
        else if (m.error) end(new Error(m.error));
        else if (m.failed) this.#o.onFailed?.(m.failed, m.why ?? '');
        else if (typeof m.id === 'number' && ask) {
          const { id } = m;
          ask(m as ExplorerAsk).then(() => say({ id, ok: true }), (e: unknown) => say({ id, error: e instanceof Error ? e.message : String(e) }));
        }
      });
      say({ url });
    });
  }

  /** Takes the folder out of Explorer. Files that were not sent yet are then in "… (not sent)" beside it. */
  async remove(): Promise<void> {
    if (!this.#proc) {
      if (!this.wanted) return;
      await this.start();
    }
    const p = this.#proc;
    if (!p) return;
    await new Promise<void>((ok) => {
      const timer = setTimeout(() => (p.kill(), ok()), 60_000);
      p.once('exit', () => (clearTimeout(timer), ok()));
      p.stdin!.write('{"t":"remove"}\n');
    });
  }

  /** The app quits: the folder stays, and works again the next time. */
  stop(): void {
    this.#proc?.stdin?.end();
    this.#proc = null;
  }
}
