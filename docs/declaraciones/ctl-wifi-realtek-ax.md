---
id: ctl-wifi-realtek-ax
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-ax
depende_de: [biblioteca, controlador, realtek-wifi]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-wifi-realtek-ax

Módulo de la familia `wifi` para los Realtek 802.11ax y 802.11be; lo común está en
[realtek-wifi](realtek-wifi.md). Investigación: [I-094](../investigacion/externa/I-094.md).

## Qué hace y qué promete
**RTL8852A, 8852B, 8852BT, 8852C y 8851B, por PCIe o USB: estación, punto de acceso o
monitor**, una interfaz a la vez, en 2,4 y 5 GHz (el 8852C también en 6 GHz) con 20, 40 y
80 MHz, cifrando en el chip con CCMP y GCMP de 128 y 256 bits y con agregación. Al tomarlo
lee la memoria de fábrica y lo deja apagado; al encenderlo carga el firmware (`rtw89/`),
prepara el MAC, carga las tablas de banda base, radio y NCTL del archivo y calibra.

- Envío: descriptores y anillos en PCIe, puntos de salida en USB, avisos de entrega y
  rearranque si una cola se atasca.
- El firmware lleva el rol, las estaciones, las claves, las tasas, las balizas y el ahorro
  (la estación unida duerme entre balizas cuando no envía nada).
- Potencia de envío por tasa, con los límites de la región y del usuario.
- Calibraciones: RCK y DACK al encender (con ADDCK en los que la usan); en cada canal la
  continua de recepción, IQK, el lazo de potencia (TSSI) y la predistorsión (DPK) en los
  cinco chips. La predistorsión no se aplica donde la fuente la salta: placas 8852A con
  amplificador externo en la banda y el primer corte del 8852C en 5 y 6 GHz.
- En marcha: ganancia automática (DIG) y la corrección de la predistorsión por
  temperatura.
- Con el Bluetooth del mismo chip, el árbitro de hardware reparte la antena.
- Si el firmware avisa de que se cayó, se apaga y se enciende entero. Suspender apaga el
  chip y reanudar lo vuelve a encender en el canal que tenía.

**RTL8922A (802.11be), por PCIe: estación, punto de acceso o monitor**, con un solo enlace,
en 2,4, 5 y 6 GHz hasta 80 MHz, con HE y EHT hasta 1024-QAM. Carga las dos imágenes del
firmware (la del MAC y la de banda base), prepara su MAC y su enlace, carga las tablas del
archivo, sintoniza, pone la potencia con sus límites, ajusta el umbral de detección y enciende
el árbitro de antena con el Bluetooth. Las
calibraciones (DACK, continua de recepción, ganancia de envío, IQK, TSSI y DPK) las hace el
firmware y se piden con órdenes; si una no termina, queda dicho y la radio sigue. Pide
firmware 0.35.49 o posterior.

**RTL8922D (802.11be), por PCIe: todavía no es una radio** ([I-136](../investigacion/externa/I-136.md)).
Al tomarlo lee su memoria de fábrica (MAC, país, placa), elige el firmware de su variante
(`rtw8922ds` para los identificadores 0x892d y 0x882d, `rtw8922d` para 0x895d) y la imagen
de su revisión analógica, enciende el MAC, prepara la memoria de paquetes y el anillo de
órdenes, carga el firmware y espera a que arranque; luego para el chip, lo apaga y responde
«no soportado» diciendo qué silicio es y qué firmware arrancó, o en qué paso falló. No
anuncia interfaz, así que no hay suspensión, retirada ni recuperación que atender. Sin
probar en un aparato.

## Dónde tener más cuidado
La cola de órdenes CH12 en PCIe y las secciones del archivo de firmware con juegos de
firmas: un largo mal calculado hace que el chip rechace la imagen. La sintonía y las
calibraciones paran el planificador de envío y lo reanudan aunque algo falle en medio. Las
tablas de radio se cargan escribiendo en el chip y además mandándoselas al firmware. Las
calibraciones de envío (IQK, TSSI, DPK) escriben en los mismos registros que la sintonía:
cada una guarda lo que toca y lo devuelve. Hay tres motores de DPK: el del 8852A, el del
8852B y 8852BT, y el que comparten el 8851B y el 8852C.

`tssi_tablas.rs` son datos del fabricante sacados de la fuente con un programa; no se
editan a mano.

### Lo que falta
- El alineado fino del TSSI, que se hace enviando tramas de prueba, en los ax.
- El reinicio por niveles de error del chip (SER): hoy, ante una caída, se rearranca
  entero.
- El reparto de tiempos con Bluetooth según lo que esté haciendo.
- 160 MHz (8852C), varias interfaces a la vez y despertar por la red.
- SDIO (8852BS y compañía): el camino entero.
- 8922D, todo lo que va detrás del firmware en marcha: MAC completo (reparto de memoria,
  dos bandas, avisos), anillos de datos y recepción y sus interrupciones, descriptores de
  envío y recepción, órdenes propias, banda base, radio, canales, calibraciones, potencia y
  límites por región, coexistencia, estación, punto de acceso, monitor, errores y
  rearranque, suspensión, retirada y ahorro. A todo ello contesta «no soportado» al tomarlo.
- 8922D, del enlace PCIe no se hace el ajuste del espacio de configuración (sincronía
  extendida) ni, en la variante 7090, el del receptor de la primera línea.
- 8922A: USB, varios enlaces a la vez (MLO), 160 MHz, 4096-QAM y el conformado de haz. La
  segunda banda base queda preparada y sin usar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware. Todo lo de arriba está escrito contra
las fuentes de I-094 y ningún chip lo ha ejecutado.
