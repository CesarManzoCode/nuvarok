---
id: teclado
tipo: declaracion
capa: pieza
codigo: usuario/teclado
depende_de: [comun, biblioteca, entorno, usb]
decisiones: [D-029]
errores: []
zonas_protegidas: []
---

# teclado

## Qué hace y qué promete
Traduce los `EventoUsb` de teclado a `entorno::Tecla` con la distribución
elegida (`latinoamericano`, `espanol`, `ingles`; otra cae en
`latinoamericano`): AltGr, teclas muertas, bloqueo de mayúsculas (solo
letras) y numérico (empieza puesto; sin él, las teclas son las de moverse).
- Los modificadores salen de cada aviso: perder avisos no deja nada pegado, y
  `RESINCRONIZADO` descarta la tecla muerta pendiente.
- Con ctrl, alt o la tecla del logotipo, `caracter` sigue diciendo la letra y
  no se compone. Las teclas soltadas llegan con `presionada: false`.
- Una muerta seguida de algo que no compone deja solo la letra; seguida de
  espacio o de sí misma, el signo. Escape y retroceso la deshacen.
- La repetición es la que da el servicio `usb`.

## Se toca libremente
Las tablas de `tablas.rs`.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
La tecla alt derecha es AltGr en las distribuciones en español y `alt` en
`ingles`.

## Pruebas
`inicio`, sección `terminal`: símbolos de las tres distribuciones, AltGr,
muertas, bloqueos, teclado numérico, atajos y resincronizado.
