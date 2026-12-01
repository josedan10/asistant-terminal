import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App.tsx";
import { startLoadBench } from "./bench.ts";
import { reportReady } from "./ready.ts";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("#root element missing");

const autoOpen = await startLoadBench();
createRoot(root).render(
  <StrictMode>
    <App autoOpen={autoOpen} />
  </StrictMode>,
);
void reportReady();
