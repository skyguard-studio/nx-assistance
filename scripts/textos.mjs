// Writes docs/textos.md: every text that a person reads in both applications, in
// the order in which they meet them. It fails if one is missing here.
//
//   node scripts/textos.mjs
import { readFileSync, writeFileSync } from "node:fs";

const root = new URL("../", import.meta.url);
const flat = (texts, path = "") =>
  Object.entries(texts).flatMap(([key, value]) =>
    typeof value === "string" ? [[path + key, value]] : flat(value, `${path}${key}.`),
  );

const applications = [
  {
    file: "apps/client/src/i18n/es.json",
    title: "Lo que lee el cliente",
    parts: {
      "Siempre a la vista": {
        title: "Título de la ventana",
        brand: "Debajo del logo",
        testBuild: "Abajo a la izquierda",
        "licences.open": "Botón, abajo a la derecha",
        "licences.title": "Encima del texto de las licencias",
        "licences.close": "Botón, debajo del texto",
      },
      "El código": {
        "code.preparing": "Al abrir, un momento",
        "code.title": "Encima del código",
        "code.expires": "Debajo del código, con la cuenta regresiva",
        "code.warning": "Debajo de la cuenta",
        "code.new": "Botón",
        "code.expired": "A los 10 minutos",
        "code.invalidated": "Después de tres intentos equivocados",
        "offline.title": "Sin internet, o con el servidor apagado",
        "code.noServer": "Solo si el programa se hizo sin la dirección del servidor",
      },
      "El pedido del técnico": {
        "consent.title": "Título",
        someone: "En lugar del nombre, si no llegó ninguno",
        "consent.unverified": "Debajo del título",
        "consent.allows": "Encima de las dos casillas",
        "consent.view": "Casilla, siempre marcada",
        "consent.control": "Casilla, se puede desmarcar",
        "consent.accept": "Botón",
        "consent.reject": "Botón",
      },
      "La sesión, en la ventana y en el aviso": {
        "active.connecting": "Después de aceptar, un momento",
        "active.connected": "Durante la sesión",
        "active.control": "En la ventana, si puede controlar",
        "active.viewOnly": "En la ventana, si solo puede mirar",
        "active.finish": "Botón, en la ventana y en el aviso",
        "active.finishing": "El mismo botón, después de apretarlo",
        "active.reconnecting": "En la ventana, durante un corte",
        "active.reconnectingNotice": "En el aviso, durante un corte",
      },
      "Cómo terminó": {
        "ended.reason.clientFinished": "Terminó el cliente",
        "ended.reason.technicianFinished": "Terminó el técnico",
        "ended.reason.timedOut": "Pasaron dos minutos sin aceptar ni rechazar",
        "ended.reason.connectionLost": "Un corte de más de 30 segundos",
        "ended.reason.security": "Las dos PC no se reconocieron: puede ser un ataque",
        "ended.reason.screenUnavailable": "No se pudo capturar la pantalla",
        "ended.reason.inputUnavailable": "No se pudo usar el mouse o el teclado",
        "ended.reason.noticeUnavailable": "Algo tapó el aviso durante 10 segundos",
        "ended.reason.broken": "Una falla del programa",
        "ended.back": "Botón, si no se ofrece un código nuevo",
      },
      "Mensajes de Windows, fuera de la ventana": {
        "native.noWebview": "La PC no tiene WebView2",
        "native.crashed": "El programa se cerró por una falla",
      },
    },
  },
  {
    file: "apps/technician/src/i18n/es.json",
    title: "Lo que lee el técnico",
    parts: {
      "Siempre a la vista": {
        title: "Título de la ventana",
        brand: "Debajo del logo",
        testBuild: "Abajo a la izquierda, y en la barra de la sesión",
        "licences.open": "Botón, abajo a la derecha",
        "licences.title": "Encima del texto de las licencias",
        "licences.close": "Botón, debajo del texto",
      },
      "La clave": {
        "key.title": "La primera vez",
        "key.hint": "Debajo del título",
        "key.save": "Botón",
        "key.cancel": "Botón, si ya había una",
        "key.invalid": "Lo que se pegó no es una clave",
        "key.notSaved": "Windows no dejó guardarla",
      },
      "El código del cliente": {
        "code.title": "Título",
        "code.hint": "Debajo del título",
        "code.connect": "Botón",
        "code.changeKey": "Botón",
        "ended.malformedCode": "Faltan o sobran números",
      },
      "La espera": {
        "waiting.joining": "Buscando ese código",
        "waiting.consent": "El cliente está viendo el pedido",
        "waiting.consentHint": "Debajo del anterior",
        "waiting.connecting": "El cliente aceptó",
        "waiting.cancel": "Botón",
      },
      "La sesión": {
        "session.screen": "No se ve: lo lee el Narrador sobre la imagen",
        "session.direct": "Abajo: las dos PC están conectadas directamente",
        "session.relayed": "Abajo: la conexión pasa por el relé",
        "session.rtt": "Abajo: cuánto tarda en ir y volver un mensaje",
        "session.fps": "Abajo: imágenes por segundo",
        "session.viewOnly": "Abajo, si el cliente no permitió controlar",
        "session.software": "Abajo, si la imagen no la prepara la placa de video del cliente",
        "session.finish": "Botón",
        "session.reconnecting": "En lugar de la imagen, durante un corte",
        "session.notice.screenProtected": "El cliente tiene una ventana de permiso o la pantalla bloqueada",
        "session.notice.inputRefused": "Se hizo clic o se escribió en una ventana de administrador",
        "session.notice.imageFailed": "Llega la imagen y no se puede mostrar",
      },
      "Por qué no empezó, o cómo terminó": {
        "ended.badCode": "No hay ninguna PC con esos primeros 4 números",
        "ended.wrongCode": "Los otros 8 no son los correctos",
        "ended.busy": "Otro técnico entró antes",
        "ended.rateLimited": "Demasiados intentos en un minuto",
        "ended.unauthorized": "El servidor no conoce la clave",
        "ended.version": "Las dos aplicaciones, o el servidor, son de versiones distintas",
        "ended.noService": "Sin internet, o con el servidor apagado",
        "ended.rejected": "El cliente rechazó o no respondió",
        "ended.codeGone": "El cliente cerró la aplicación o pidió otro código",
        "ended.clientFinished": "Terminó el cliente",
        "ended.connectionLost": "Un corte de más de 30 segundos",
        "ended.security": "Las dos PC no se reconocieron: puede ser un ataque",
        "ended.screenUnavailable": "La PC del cliente no pudo capturar su pantalla",
        "ended.inputUnavailable": "La PC del cliente no pudo usar el mouse o el teclado",
        "ended.back": "Botón, cuando no conviene volver a intentar",
      },
      "Mensajes de Windows, fuera de la ventana": {
        "native.noWebview": "La PC no tiene WebView2",
        "native.crashed": "El programa se cerró por una falla",
      },
    },
  },
];

const cell = (text) => text.replaceAll("|", "\\|").replaceAll("\n", "<br>");
const lines = [
  "# Textos de las dos aplicaciones",
  "",
  "En el orden en que aparecen, para corregirlos. Lo que está entre llaves lo completa el programa: `{nombre}` es el del técnico.",
  "",
  "Este archivo se hace con `node scripts/textos.mjs`. Para cambiar un texto hay que cambiarlo en el `es.json` de su aplicación y volver a hacerlo.",
];
for (const { file, title, parts } of applications) {
  const texts = new Map(flat(JSON.parse(readFileSync(new URL(file, root), "utf8"))));
  lines.push("", `## ${title}`, "", `En \`${file}\`.`);
  for (const [part, keys] of Object.entries(parts)) {
    lines.push("", `### ${part}`, "", "| Texto | Cuándo o dónde | Nombre en el archivo |", "|---|---|---|");
    for (const [key, when] of Object.entries(keys)) {
      if (!texts.has(key)) throw new Error(`${file} no tiene "${key}"`);
      lines.push(`| ${cell(texts.get(key))} | ${when} | \`${key}\` |`);
      texts.delete(key);
    }
  }
  if (texts.size > 0) throw new Error(`Faltan en este script, de ${file}: ${[...texts.keys()].join(", ")}`);
}
writeFileSync(new URL("docs/textos.md", root), `${lines.join("\n")}\n`);
