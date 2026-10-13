import { invoke } from "@tauri-apps/api/core";
import { render } from "solid-js/web";
import { App } from "./App";
import "./styles.css";

void invoke("mark", { name: "js_start" });

render(() => <App />, document.getElementById("root")!);
