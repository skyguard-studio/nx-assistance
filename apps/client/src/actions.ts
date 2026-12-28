/** What the person can ask for. The Rust side decides whether it makes sense. */
export interface Actions {
  newCode(): void;
  goBack(): void;
  accept(request: number, control: boolean): void;
  reject(request: number): void;
  finish(): void;
  /** The time of the code on the screen is over. */
  expired(): void;
}

/** `gone` is aborted when the view leaves the screen. */
export type View<S> = (state: S, actions: Actions, gone: AbortSignal) => HTMLElement;
