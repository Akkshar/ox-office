import { createSignal, For } from "solid-js";

const TABS = ["File", "Home", "Insert", "Layout", "References", "Review", "View"];

// Stub: the real ribbon is data-driven (CommandId + args) and lands in M3.
const HOME_GROUPS: { name: string; commands: string[] }[] = [
  { name: "Clipboard", commands: ["Paste", "Cut", "Copy"] },
  { name: "Font", commands: ["B", "I", "U", "Font colour"] },
  { name: "Paragraph", commands: ["Bullets", "Numbering", "Align"] },
  { name: "Styles", commands: ["Normal", "Heading 1", "Heading 2"] },
];

export function Ribbon() {
  const [tab, setTab] = createSignal("Home");
  return (
    <header class="ribbon">
      <nav class="ribbon-tabs" role="tablist">
        <For each={TABS}>
          {(t) => (
            <button role="tab" aria-selected={tab() === t} classList={{ active: tab() === t }} onClick={() => setTab(t)}>
              {t}
            </button>
          )}
        </For>
      </nav>
      <div class="ribbon-body" role="tabpanel">
        <For each={HOME_GROUPS}>
          {(g) => (
            <section class="ribbon-group">
              <div class="ribbon-commands">
                <For each={g.commands}>{(c) => <button disabled>{c}</button>}</For>
              </div>
              <span class="ribbon-group-name">{g.name}</span>
            </section>
          )}
        </For>
      </div>
    </header>
  );
}
