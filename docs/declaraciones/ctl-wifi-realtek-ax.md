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
[realtek-wifi](realtek-wifi.md). Investigación: [I-094](../investigacion/externa/I-094.md) e
[I-137](../investigacion/externa/I-137.md).

## Qué hace y qué promete
**RTL8852A, 8852B, 8852BT, 8852C y 8851B, por PCIe o USB: estación, punto de acceso o
monitor**, una interfaz a la vez, en 2,4 y 5 GHz (el 8852C también en 6 GHz) con 20, 40 y
80 MHz (el 8852C hasta 160 MHz en 5 y 6), cifrando en el chip con CCMP y GCMP de 128 y 256 bits y con agregación. Al tomarlo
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
- Fallos del chip (SER), por niveles: los leves los arregla el firmware y quedan dichos; los
  del MAC se curan reiniciando con él el envío y la recepción, sin perder la asociación (lo que
  estaba en vuelo se da por no entregado); si eso no termina, o el aviso es grave, el chip se
  apaga y se enciende entero. Cada aviso queda dicho con sus registros de error. Vale también
  para el 8922A.
- Suspender apaga el chip y reanudar lo vuelve a encender en el canal que tenía.

**RTL8922A (802.11be), por PCIe: estación, punto de acceso o monitor**,
en 2,4, 5 y 6 GHz, hasta 160 MHz en 5 y 6, con HE y EHT hasta 4096-QAM. Si el ejemplar
llega a 4096-QAM lo dice el firmware: al tomar el aparato se carga, se pregunta y se apaga, y
si no contesta se anuncia hasta 1024-QAM. Carga las dos imágenes del
firmware (la del MAC y la de banda base), prepara su MAC y su enlace, carga las tablas del
archivo, sintoniza, pone la potencia con sus límites, ajusta el umbral de detección y enciende
el árbitro de antena con el Bluetooth. Las
calibraciones (DACK, continua de recepción, ganancia de envío, IQK, TSSI y DPK) las hace el
firmware y se piden con órdenes; si una no termina, queda dicho y la radio sigue. Pide
firmware 0.35.49 o posterior.

Como estación de un punto Wi-Fi 7 usa **dos enlaces a la vez (MLO)**, en bandas distintas, si el
ejemplar tiene dos cadenas. El enlace de la asociación va en la primera banda base con la cadena A
y el otro en la segunda con la B, cada uno con su MAC, su puerto, su MACID, sus direcciones y su
canal; la radio se reparte al activar los enlaces y vuelve a las dos cadenas al dejar la red. Las
claves de pareja valen para los dos; las de grupo, que son de cada enlace, las descifra el
servicio. Los datos salen con el MACID principal y el chip elige el enlace; la gestión, por el que
dice el servicio. El ahorro duerme y despierta los dos. Si el segundo no se puede poner en
marcha queda dicho y la conexión sigue con uno; el punto lo da por dormido. No se usa EMLSR.

**RTL8922D (802.11be):** se reconoce y se responde «no soportado» sin tocarlo. No se anuncia
como radio.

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
- Fallos del chip: se miran una vez por segundo, no por interrupción; los avisos de error de
  cada bloque del MAC quedan como arranca el chip (se habilitan los generales); no se guarda
  el volcado de memoria del firmware al caer.
- El reparto de tiempos con Bluetooth según lo que esté haciendo.
- Varias interfaces a la vez y despertar por la red.
- SDIO (8852BS y compañía): el camino entero.
- 8922D, entero: su MAC, su enlace PCIe, sus descriptores, sus tablas y su sintonía son
  otra variante de la del 8922A.
- 8922A: USB y el conformado de haz. El 8922AE-VS (10ec:892b) no se reconoce.
- Con dos enlaces: la caída de uno solo no la detecta el módulo (la conexión la da por perdida
  el servicio); quitar o añadir enlaces sin volver a asociarse (reconfiguración) y el reparto
  de tráfico por TID entre ellos (TTLM) no están; el ajuste de ganancia por ruido (DIG) solo
  mueve la primera banda base; un punto de acceso propio no ofrece varios enlaces.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware. Todo lo de arriba está escrito contra
las fuentes de I-094 y ningún chip lo ha ejecutado.
