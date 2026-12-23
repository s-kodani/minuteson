import { createContext, useContext, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { InfoPopover } from "./info-popover";

/** The slot beside the screen name in the common header. */
export const ScreenInfoHost = createContext<HTMLElement | null>(null);

/** Shows a screen's help (ⓘ) beside its name in the common header. */
export function ScreenInfo({ label, children }: { label: string; children: ReactNode }) {
  const host = useContext(ScreenInfoHost);
  return host ? createPortal(<InfoPopover label={label}>{children}</InfoPopover>, host) : null;
}
