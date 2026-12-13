// All preview links still open their image when scripts are disabled.
const choices = [...document.querySelectorAll(".choice")];
const screenLink = document.querySelector(".screen");
const enlarge = document.querySelector(".enlarge");
const dialog = document.querySelector("dialog");
let current = 0;

function select(index) {
  choices[current].removeAttribute("aria-current");
  current = (index + choices.length) % choices.length;
  const choice = choices[current];
  const name = choice.querySelector("strong").textContent;
  choice.setAttribute("aria-current", "true");
  screenLink.href = enlarge.href = choice.href;
  screenLink.setAttribute("aria-label", "Enlarge the " + name + " screenshot");
  for (const image of document.querySelectorAll(".screen img, .viewer img")) {
    image.alt = choice.dataset.alt;
    image.src = choice.href;
  }
  for (const caption of document.querySelectorAll(".caption")) {
    caption.textContent = name + " · " + choice.dataset.theme;
  }
}

function onClick(link, action) {
  link.addEventListener("click", event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || event.button) return;
    event.preventDefault();
    action();
  });
}

choices.forEach((choice, index) => {
  onClick(choice, () => select(index));
  choice.addEventListener("keydown", event => {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    select(index + (event.key === "ArrowUp" ? -1 : 1));
    choices[current].focus();
  });
});

if (dialog.showModal) {
  function openViewer() {
    select(current);
    dialog.showModal();
  }
  onClick(screenLink, openViewer);
  onClick(enlarge, openViewer);
  dialog.querySelector(".close").addEventListener("click", () => dialog.close());
  dialog.addEventListener("click", event => {
    if (event.target === dialog) dialog.close();
  });
  for (const button of dialog.querySelectorAll("[data-direction]")) {
    button.addEventListener("click", () => select(current + Number(button.dataset.direction)));
  }
  dialog.addEventListener("keydown", event => {
    if (event.key === "ArrowRight") select(current + 1);
    if (event.key === "ArrowLeft") select(current - 1);
  });
}
