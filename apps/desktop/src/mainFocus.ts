import { createContext, useContext, useEffect, useRef } from "react";
import type { Action } from "./keys.ts";

/** Takes a motion for the main region; false when it has nothing to move. */
export type MainKeyHandler = (action: Action) => boolean;

export interface MainFocus {
  /** The main region has the keyboard. */
  active: boolean;
  /** Where the view on screen (timeline, changes) registers to receive the motions. */
  bus: { current: MainKeyHandler | null };
}

export const MainFocusContext = createContext<MainFocus>({ active: false, bus: { current: null } });

/** Lines the keys scroll by in a plain scroller. */
export const LINE_PX = 32;

/** Let the view on screen take j, k, gg, G and the paging keys while the main region is focused. */
export function useMainKeys(handler: MainKeyHandler): boolean {
  const { bus, active } = useContext(MainFocusContext);
  const latest = useRef(handler);
  latest.current = handler;
  useEffect(() => {
    const mine: MainKeyHandler = (action) => latest.current(action);
    bus.current = mine;
    return () => {
      if (bus.current === mine) bus.current = null;
    };
  }, [bus]);
  return active;
}

/** Scroll a plain element for a motion (the plans and teams view has nothing finer to move). */
export function scrollFor(el: HTMLElement | null, action: Action): boolean {
  if (!el) return false;
  if (action.type === "move" || action.type === "page")
    el.scrollTop = Math.max(0, el.scrollTop + action.by * LINE_PX);
  else if (action.type === "goto") {
    if (action.where === "first") el.scrollTop = 0;
    else if (action.where === "last") el.scrollTop = el.scrollHeight;
    else return false;
  } else return false;
  return true;
}
