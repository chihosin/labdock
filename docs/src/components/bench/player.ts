import { stages, frame, stagePosition, duration, timestamp } from "./stages";

export function setupPlayer(player: HTMLElement) {
  const full = player.dataset.full === "true";
  const play = player.querySelector<HTMLButtonElement>(".play")!;
  const steps = [...player.querySelectorAll<HTMLButtonElement>("[data-step]")];
  const descriptions = player.querySelectorAll("article");
  const slider = player.querySelector("input");
  const clock = player.querySelector(".clock")!;
  const expand = player.querySelector<HTMLAnchorElement>(".titlebar a");
  const label = expand?.querySelector("span");
  const fullLabel = label?.textContent;
  const command = player.querySelector("[data-command]")!;
  const camera = player.querySelector("[data-camera]")!;
  const tags = player.querySelector(".tags")!;
  const language = document.querySelector<HTMLAnchorElement>("#switch-lang")!;
  const packets = player.querySelectorAll("[data-packet]");
  const overlay = player.querySelector("[data-overlay]")!;
  const markers = overlay.querySelectorAll("[data-marker]");
  const focus = player.querySelector("[data-target]")!;
  const scan = player.querySelector("[data-scan]")!;
  const motion = matchMedia("(prefers-reduced-motion: reduce)");
  let current = -1;
  let position = 0;
  let playing = false;
  let visible = false;
  let previous = 0;
  let request = 0;
  let overview = !full;

  function updateLink(index: number) {
    if (!expand || !label) return;
    const showAll = overview && index === 0;
    expand.hash = showAll ? "" : stages[index].id;
    label.textContent = showAll ? fullLabel! : expand.dataset.jump!;
    clock.textContent = timestamp(showAll ? duration : stagePosition(index));
  }

  function draw(seconds: number) {
    position = seconds;
    const { index, progress, transform, ease } = frame(seconds);
    if (current !== index) {
      current = index;
      const stage = stages[index];
      if (full) {
        language.hash = stage.id;
        if (stages.some(s => "#" + s.id === location.hash)) history.replaceState(null, "", "#" + stage.id);
      }
      updateLink(index);
      markers.forEach((marker, i) => marker.setAttribute("display", index === i ? "inline" : "none"));
      steps.forEach((step, i) => step.setAttribute("aria-pressed", String(index === i)));
      descriptions.forEach((article, i) => article.hidden = i !== index);
      command.textContent = stage.command;
      player.querySelector("[data-screen]")!.textContent = stage.screen;
      player.querySelector("[data-trace]")!.setAttribute("opacity", index === 2 ? "0" : "1");
      player.querySelector("[data-wave]")!.setAttribute("opacity", index === 2 ? "1" : "0");
    }
    steps[index].style.setProperty("--progress", String(motion.matches ? 1 : progress));
    if (slider) {
      slider.value = String(seconds);
      slider.style.setProperty("--progress", (seconds / duration) * 100 + "%");
      const time = timestamp(seconds) + " / " + timestamp(duration);
      if (clock.textContent !== time) clock.textContent = time;
    }
    const wide = overview || (motion.matches && playing);
    camera.setAttribute("transform", wide ? "" : transform);
    tags.setAttribute("opacity", String(wide ? 1 : 1 - ease));
    overlay.setAttribute("opacity", wide ? "0" : String(Math.max(0, (ease - .9) * 10)));
    focus.setAttribute("opacity", index === 3 ? String(ease) : "0");
    scan.setAttribute("transform", "translate(0 " + 65*progress + ")");
    packets.forEach(line => line.setAttribute("stroke-dashoffset", String(-seconds*62)));
  }

  function tick(now: number) {
    const elapsed = previous ? (now - previous) / 1000 : 0;
    previous = now;
    const next = position + elapsed;
    draw(full ? Math.min(next, duration) : next % duration);
    if (position >= duration) setPlaying(false);
    else request = requestAnimationFrame(tick);
  }
  function setPlaying(value: boolean) {
    cancelAnimationFrame(request);
    playing = value;
    player.dataset.playing = String(value);
    play.setAttribute("aria-label", value ? play.dataset.pause! : play.dataset.play!);
    previous = 0;
    if (value && visible && !document.hidden) request = requestAnimationFrame(tick);
  }
  function seek(seconds: number) {
    overview = false;
    setPlaying(false);
    draw(seconds);
    updateLink(current);
  }
  function jump() {
    const index = stages.findIndex(stage => "#" + stage.id === location.hash);
    if (index >= 0) seek(stagePosition(index));
  }
  play.addEventListener("click", () => {
    if (position >= duration) draw(0);
    if (!full && !playing) {
      overview = true;
      updateLink(current);
    }
    setPlaying(!playing);
  });
  steps.forEach((step, index) => step.addEventListener("click", () => {
    seek(stagePosition(index));
    if (full && !location.hash) history.replaceState(null, "", "#" + stages[index].id);
  }));
  slider?.addEventListener("input", () => seek(slider.valueAsNumber));
  if (full) window.addEventListener("hashchange", jump);
  document.addEventListener("visibilitychange", () => setPlaying(playing));
  motion.addEventListener("change", () => seek(position));
  if (full && stages.some(stage => "#" + stage.id === location.hash)) jump();
  else {
    draw(0);
    setPlaying(!motion.matches);
  }
  new IntersectionObserver(entries => {
    visible = entries[0].isIntersecting;
    setPlaying(playing);
  }).observe(player.querySelector(".monitor")!);
}
