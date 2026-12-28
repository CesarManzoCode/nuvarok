---
id: video-flujo
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/video-flujo
depende_de: []
decisiones: [D-011, D-029]
errores: []
zonas_protegidas: []
---

# video-flujo

## Qué hace y qué promete
Lee las cabeceras de los flujos de video (H.264, H.265 y VP9) y escribe bits (Annex B)
para los módulos de gráficas; no depende de ningún fabricante. Reparte los huecos de las
imágenes de referencia entre los búferes del cliente (`Huecos`). Los datos vienen de
fuera: lo que no se puede leer da un error y nada se indexa sin comprobar.

## Se toca libremente
Los mensajes de error.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
La usan varios módulos: un cambio de lo que devuelven las cabeceras se revisa en todos.

## Pruebas
Ninguna todavía.
