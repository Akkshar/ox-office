import { invoke } from "@tauri-apps/api/core";
import { Ribbon } from "./Ribbon";
import { DocumentView } from "./DocumentView";
import { runIpcBench } from "./bench";

export function App() {
  const onFirstFrame = async () => {
    await invoke("mark", { name: "first_frame" });
    if (await invoke<boolean>("bench_mode")) {
      const report = await runIpcBench();
      await invoke("bench_report", { report });
    }
  };

  return (
    <div class="app">
      <Ribbon />
      <DocumentView onFirstFrame={onFirstFrame} />
      <footer class="status">Page 1 of 1007 · M0 shell</footer>
    </div>
  );
}
