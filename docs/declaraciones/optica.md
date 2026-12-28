---
id: optica
tipo: declaracion
capa: pieza
codigo: usuario/optica
depende_de: [scsi, comun, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# optica

## Qué hace y qué promete
Unidades ópticas por MMC sobre cualquier `Ejecutor`: disco puesto, índice y
sesiones, datos y audio, bandeja, velocidad, región y protección (solo se
informa); formatear, borrar, grabar pistas con simulación donde existe, cerrar y
verificar; y el disco como `AparatoBloques` de solo lectura. La usan [disco](disco.md) (`Cliente::optica`), el montaje de discos de
[ancla](ancla.md) y las órdenes `optica` y `grabar` del [interprete](interprete.md). Fuentes: I-104 e
[I-129](../investigacion/externa/I-129.md).

- `sesion.rs` (`grabar_sesion`, 2026-12-27, escrito, sin compilar ni probar): todo de una vez
  en un disco en blanco, SAO en CD y DAO en DVD-R/RW. La unidad recibe antes el plano
  completo; no quedan cortes entre pistas.
- `texto.rs`: CD-TEXT, en ISO 8859-1 y un idioma. `leer` da el primero que traiga el disco.
- `cue.rs`: planos `.cue` con uno o varios archivos, pausas, índices, ISRC, catálogo y textos.

## Se toca libremente
Descripciones y plazos.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
`grabar.rs`: el orden de las órdenes por tipo de disco; un error gasta un
disco que no se puede volver a grabar. `sesion.rs#plano` y lo que se manda después tienen que
medir lo mismo, sector por sector.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un aparato.

## Lo que falta
- Autenticación de CSS y AACS: exige claves con licencia; no está y no se
  puede escribir de fuentes libres de esa obligación.
- De una vez: una segunda sesión en un disco empezado (las unidades la rechazan), datos y
  audio en la misma sesión, y pistas `.cue` que no sean AUDIO o MODE1/2048.
- CD-TEXT en varios idiomas o con letras de dos bytes.
- La grabación termina con error si se corta: no se retoma.
