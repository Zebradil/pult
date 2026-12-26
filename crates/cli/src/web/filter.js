// Hides the rows that do not contain the typed text. The page works without it.
const input = document.getElementById("filter");
input.hidden = false;
input.addEventListener("input", () => {
  const text = input.value.trim().toLowerCase();
  for (const group of document.querySelectorAll("main > details")) {
    let shown = 0;
    for (const row of group.querySelectorAll("tbody tr")) {
      row.hidden = !row.textContent.toLowerCase().includes(text);
      if (!row.hidden) shown++;
    }
    group.querySelector(".count").textContent = shown;
    // A match in a folded group must not go unnoticed.
    if (text && shown) group.open = true;
  }
});
