"use strict";

const messages = {
  linked: "Perfil vinculado. Ya puedes abrir una consola desde Grant.",
  unlinked: "Otro perfil de Firefox recibe las consolas de Grant. Pulsa el botón para usar este.",
  containers: "Habilita las pestañas contenedoras de Firefox y vuelve a abrir este panel.",
  host: "Instala o reinstala el host local de Grant y vuelve a abrir este panel.",
  version: "Actualiza Grant y Grant Containers juntos para usar versiones compatibles.",
};
const status = document.querySelector("#status");
const button = document.querySelector("#link");

async function update(operation) {
  button.disabled = true;
  try {
    const response = await browser.runtime.sendMessage(operation);
    status.textContent = messages[response.status] || messages.host;
    button.disabled = response.status !== "unlinked";
  } catch {
    status.textContent = messages.host;
  }
}

button.addEventListener("click", () => update("link"));
update("status");
