import { invoke } from "@tauri-apps/api/core";
import { createContext } from "react";

/** Opens a web address outside Rook. */
export type OpenLink = (href: string) => Promise<void>;

/** The person's default browser, through the shell (which only opens `http(s)` addresses). */
export const openInBrowser: OpenLink = (href) => invoke("link_open", { url: href });

/** How links in agent replies open; tests swap it out. */
export const LinkOpenerContext = createContext<OpenLink>(openInBrowser);
