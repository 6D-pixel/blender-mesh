// blender-mesh console page: workers and render jobs, refreshed every 2 s.
// Plain browser JavaScript; mesh-llm loads it as an ES module and calls
// registerMeshPluginUi(host). Data comes from the plugin's own tools
// (render, workers, render_status, cancel_render) through host.network.

const REFRESH_MS = 2000;
const FORM_KEY = "blender-mesh.render-form";

export async function registerMeshPluginUi(_host) {
  return { pages: { jobs: mountJobsPage } };
}

async function callTool(host, tool, input = {}) {
  return host.network.json(`tools/${tool}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(input),
  });
}

function el(tag, text, style = {}) {
  const node = document.createElement(tag);
  if (text !== undefined && text !== null) node.textContent = String(text);
  Object.assign(node.style, style);
  return node;
}

function short(id) {
  return id === "local" ? "this machine" : `${id.slice(0, 10)}…`;
}

function seconds(total) {
  const s = Math.round(total ?? 0);
  return s >= 60 ? `${Math.floor(s / 60)} min ${s % 60} s` : `${s} s`;
}

function mountJobsPage({ element, host, page }) {
  const t = host.appearance.tokens;
  const cell = { borderBottom: `1px solid ${t.borderSoft}`, padding: "6px 10px", textAlign: "left", verticalAlign: "top" };
  const panel = {
    background: t.panelStrong,
    border: `1px solid ${t.border}`,
    borderRadius: t.radiusLarge,
    display: "grid",
    gap: "10px",
    padding: "16px",
  };
  Object.assign(element.style, { display: "grid", gap: "18px", maxWidth: "980px", padding: "4px", color: t.foreground });

  const heading = el("h2", page.label, { fontSize: "1.25rem", fontWeight: "650", margin: "0" });
  const note = el("p", "Start a render below, or with `mesh-llm plugins call blender-mesh render`. This page shows every machine that can render and the jobs started from this machine.", { margin: "0", maxWidth: "72ch", opacity: "0.8" });
  const formBox = el("section", undefined, panel);
  const workersBox = el("section", undefined, panel);
  const jobsBox = el("section", undefined, panel);
  const error = el("p", "", { color: t.bad, margin: "0" });
  element.replaceChildren(heading, note, error, formBox, workersBox, jobsBox);

  const buttonStyle = {
    background: t.panel, border: `1px solid ${t.border}`, borderRadius: t.radius,
    color: t.foreground, cursor: "pointer", font: "inherit", padding: "4px 10px",
  };
  const inputStyle = {
    background: t.panel, border: `1px solid ${t.border}`, borderRadius: t.radius,
    color: t.foreground, font: "inherit", padding: "4px 8px", boxSizing: "border-box", width: "100%",
  };

  function field(label, input, width) {
    const wrap = el("label", undefined, { display: "grid", gap: "4px", fontSize: "0.8rem", flex: width ? `0 0 ${width}` : "1 1 280px" });
    wrap.append(el("span", label, { opacity: "0.8" }), input);
    return wrap;
  }

  function input(type, placeholder) {
    const node = el("input", undefined, inputStyle);
    node.type = type;
    node.placeholder = placeholder;
    if (type === "number") node.min = "0";
    return node;
  }

  function buildForm() {
    const scene = input("text", "/path/to/scene.blend");
    const start = input("number", "1");
    const end = input("number", "48");
    const samples = input("number", "scene's");
    const resolution = input("number", "100");
    const saved = (() => { try { return JSON.parse(localStorage.getItem(FORM_KEY) || "{}"); } catch { return {}; } })();
    scene.value = saved.scene ?? "";
    start.value = saved.start ?? "1";
    end.value = saved.end ?? "";
    samples.value = saved.samples ?? "";
    resolution.value = saved.resolution ?? "";

    const button = el("button", "Render", { ...buttonStyle, background: t.good, color: "white", fontWeight: "600", padding: "6px 18px", alignSelf: "end" });
    const status = el("p", "", { margin: "0", fontSize: "0.85rem" });
    const row = el("div", undefined, { display: "flex", flexWrap: "wrap", gap: "10px", alignItems: "end" });
    row.append(
      field("Scene (.blend on this machine)", scene),
      field("First frame", start, "90px"),
      field("Last frame", end, "90px"),
      field("Samples", samples, "90px"),
      field("Resolution %", resolution, "100px"),
      button,
    );

    async function submit(event) {
      event?.preventDefault();
      const values = { scene: scene.value.trim(), start: start.value, end: end.value, samples: samples.value, resolution: resolution.value };
      if (!values.scene || values.start === "") {
        status.style.color = t.bad;
        status.textContent = "Give a scene path and a first frame.";
        return;
      }
      localStorage.setItem(FORM_KEY, JSON.stringify(values));
      const args = { scene: values.scene, start: Number(values.start) };
      if (values.end !== "") args.end = Number(values.end);
      const settings = {};
      if (values.samples !== "") settings.samples = Number(values.samples);
      if (values.resolution !== "") settings.resolution_percent = Number(values.resolution);
      if (Object.keys(settings).length) args.settings = settings;

      button.disabled = true;
      status.style.color = t.foreground;
      status.textContent = "Starting…";
      try {
        const reply = await callTool(host, "render", args);
        const workers = (reply?.workers || []).map(short).join(", ");
        const leftOut = reply?.left_out && Object.keys(reply.left_out).length ? ` Left out: ${JSON.stringify(reply.left_out)}` : "";
        status.textContent = `Started ${reply?.job_id ?? "job"}: ${reply?.chunks ?? "?"} chunks on ${workers || "?"}.${leftOut}`;
        host.notifications.show({ title: `Started ${reply?.job_id ?? "render"}`, tone: "success" });
      } catch (e) {
        status.style.color = t.bad;
        status.textContent = `Could not start: ${e}`;
      }
      button.disabled = false;
      refresh();
    }

    const form = el("form", undefined, { display: "grid", gap: "10px", margin: "0" });
    form.append(row, status);
    form.addEventListener("submit", submit);
    formBox.replaceChildren(el("h3", "Start a render", { fontSize: "0.95rem", margin: "0" }), form);
  }

  function table(headers, rows) {
    const tableNode = el("table", undefined, { borderCollapse: "collapse", width: "100%", fontSize: "0.875rem" });
    const head = el("tr");
    for (const h of headers) head.append(el("th", h, { ...cell, fontWeight: "600" }));
    tableNode.append(head);
    for (const row of rows) {
      const tr = el("tr");
      for (const value of row) {
        const td = el("td", undefined, cell);
        if (value instanceof Node) td.append(value);
        else td.textContent = value ?? "";
        tr.append(td);
      }
      tableNode.append(tr);
    }
    return tableNode;
  }

  function renderWorkers(data) {
    const rows = [];
    const add = (name, info, usable) => {
      rows.push([
        name,
        info.worker ? "yes" : "no",
        info.blender_version || "—",
        (info.gpus || []).join(", ") || "—",
        info.backend || "—",
        usable === undefined ? "" : usable ? "yes" : "no",
      ]);
    };
    add("this machine", data.this_node || {}, undefined);
    for (const [id, info] of Object.entries(data.peers || {})) {
      if (info.error) rows.push([short(id), "?", "—", "—", "—", info.error]);
      else add(short(id), info, info.usable);
    }
    workersBox.replaceChildren(
      el("h3", "Machines", { fontSize: "0.95rem", margin: "0" }),
      table(["Machine", "Renders jobs", "Blender", "GPU", "Back end", "Usable now"], rows),
    );
  }

  function renderJobs(jobs) {
    const entries = Object.entries(jobs || {}).reverse();
    const rows = entries.map(([id, job]) => {
      const pct = job.frames_total ? Math.round((100 * job.frames_done) / job.frames_total) : 0;
      const bar = el("div", undefined, { background: t.borderSoft, borderRadius: "4px", height: "8px", minWidth: "120px" });
      bar.append(el("div", undefined, { background: job.state === "failed" ? t.bad : t.good, borderRadius: "4px", height: "8px", width: `${pct}%` }));
      const progress = el("div", undefined, { display: "grid", gap: "4px" });
      progress.append(bar, el("span", `${job.frames_done}/${job.frames_total} frames (${pct}%)`));
      const perWorker = Object.entries(job.workers || {})
        .map(([w, s]) => `${short(w)}: ${s.frames} frames${s.seconds_per_frame ? `, ${s.seconds_per_frame} s/frame` : ""}${s.dropped ? " (dropped)" : ""}`)
        .join("\n");
      const details = el("div", undefined, { display: "grid", gap: "4px", whiteSpace: "pre-line" });
      details.append(el("span", perWorker));
      if (job.running?.length) details.append(el("span", `rendering: ${job.running.join(", ")}`, { opacity: "0.8" }));
      if (job.video) details.append(el("span", `video: ${job.video}`, { opacity: "0.8" }));
      if (job.error) details.append(el("span", job.error, { color: t.bad }));
      let action = "";
      if (job.state === "running") {
        action = el("button", "Cancel", buttonStyle);
        action.addEventListener("click", async () => {
          action.disabled = true;
          try {
            await callTool(host, "cancel_render", { job_id: id });
            host.notifications.show({ title: `Cancelled ${id}`, tone: "success" });
          } catch (e) {
            host.notifications.show({ title: "Cancel failed", description: String(e), tone: "error" });
          }
          refresh();
        });
      }
      return [id, job.state, progress, seconds(job.elapsed_seconds), details, action];
    });
    jobsBox.replaceChildren(
      el("h3", "Render jobs", { fontSize: "0.95rem", margin: "0" }),
      rows.length ? table(["Job", "State", "Progress", "Time", "Workers", ""], rows) : el("p", "No jobs yet.", { margin: "0", opacity: "0.8" }),
    );
  }

  let stopped = false;
  let timer = null;
  buildForm();
  async function refresh() {
    try {
      const [workers, jobs] = await Promise.all([callTool(host, "workers"), callTool(host, "render_status")]);
      if (stopped) return;
      error.textContent = "";
      renderWorkers(workers);
      renderJobs(jobs);
    } catch (e) {
      if (!stopped) error.textContent = `Could not reach blender-mesh: ${e}`;
    }
  }
  function loop() {
    refresh().finally(() => {
      if (!stopped) timer = setTimeout(loop, REFRESH_MS);
    });
  }
  loop();

  return {
    unmount() {
      stopped = true;
      clearTimeout(timer);
      element.replaceChildren();
    },
  };
}
