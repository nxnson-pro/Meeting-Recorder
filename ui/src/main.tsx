import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { ConsentPrompt } from "./ConsentPrompt";
import { MainWindow } from "./MainWindow";
import "./styles.css";

// One bundle, several windows: the Rust side opens `index.html?view=<name>&...`.
const params = new URLSearchParams(window.location.search);
const view = params.get("view");

function App() {
  if (view === "consent") {
    const promptId = Number(params.get("prompt"));
    return <ConsentPrompt promptId={promptId} app={params.get("app") ?? ""} />;
  }
  if (view === "main") {
    return <MainWindow />;
  }
  return <p className="placeholder">Meeting Recorder đang chạy trên menu bar.</p>;
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
