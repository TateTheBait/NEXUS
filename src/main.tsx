import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { refuseStrayFiles } from "./features/browser/dnd";
import { TabWindow } from "./features/workspace/TabWindow";
import { tabPayload } from "./lib/tabWindow";
import "@fontsource-variable/inter";
import "./styles.css";

refuseStrayFiles();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    {tabPayload ? <TabWindow initial={tabPayload} /> : <App />}
  </StrictMode>,
);
