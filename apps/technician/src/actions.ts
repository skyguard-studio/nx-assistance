import type { State } from "./state";

/** What the technician can ask for. */
export interface Actions {
  /** `code` as it was written. */
  connect(code: string): void;
  /** Leaves, at any moment. */
  finish(): void;
  saveKey(key: string): void;
  changeKey(): void;
  keepKey(): void;
  goBack(): void;
}

/** A view on the page. It is only made again for another view: the image must not
 * move, and what has the focus must keep it. */
export type View<S extends State> = {
  root: HTMLElement;
  update(state: S): void;
  /** Once it is on the page. */
  arrive?(): void;
};
