// Filters the contents, marks the section being read, and folds them on a small screen.
const contents = document.querySelector(".contents");
const list = contents.querySelector("nav");
const field = contents.querySelector("input");
const links = [...contents.querySelectorAll("a")];
const targets = links.map(link => document.getElementById(link.hash.slice(1)));
const wide = matchMedia("(min-width: 64rem)");

field.hidden = false;
contents.classList.add("folded");

function filter() {
  const words = field.value.toLowerCase().split(/\s+/).filter(Boolean);
  contents.classList.toggle("filtered", words.length > 0);
  for (const link of links) {
    const text = link.textContent.toLowerCase();
    link.classList.toggle("match", words.every(word => text.includes(word)));
  }
}

function mark() {
  let here = -1;
  targets.forEach((target, i) => {
    if (target.tagName !== "DFN" && target.getBoundingClientRect().top < 120) here = i;
  });
  if (links[here]?.hasAttribute("aria-current")) return;
  contents.querySelector("[aria-current]")?.removeAttribute("aria-current");
  contents.querySelectorAll(".here").forEach(item => item.classList.remove("here"));
  if (here < 0) return;
  links[here].setAttribute("aria-current", "location");
  for (let item = links[here].closest("li"); item; item = item.parentElement.closest("li")) {
    item.classList.add("here");
  }
  if (!contents.matches(":focus-within")) list.scrollTop = links[here].offsetTop - list.clientHeight / 3;
}

field.addEventListener("input", filter);
field.addEventListener("keydown", event => {
  const first = contents.querySelector("a.match");
  if (event.key === "Enter" && field.value && first) first.click();
  if (event.key === "Escape") { field.value = ""; filter(); field.blur(); }
});
document.addEventListener("keydown", event => {
  if (event.key !== "/" || event.target.closest("input")) return;
  event.preventDefault();
  contents.open = true;
  field.focus();
});
contents.addEventListener("click", event => {
  if (event.target.closest("a") && !wide.matches) contents.open = false;
});
const fold = () => { contents.open = wide.matches; };
wide.addEventListener("change", fold);
addEventListener("scroll", mark, { passive: true });
fold();
mark();
