import React from "react";
import ReactDOM from "react-dom/client";
import Shell from "./app/Shell";
import { installFrontendLog } from "./app/frontendLog";
import { cutFiles, onCutFiles } from "./fileops/api";
import { followCutFiles } from "./fileops/cutStore";
import "./styles/tokens.css";
import "./styles/app.css";
import "./styles/shell.css";

installFrontendLog();
// Cut files show dimmed in every grid; the clipboard is followed for as long as the page lives.
followCutFiles({ cutFiles, onCutFiles }, (what, e) => console.error(`${what} failed`, e));

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Shell />
  </React.StrictMode>,
);
