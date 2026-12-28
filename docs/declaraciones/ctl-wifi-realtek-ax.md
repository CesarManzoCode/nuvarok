---
id: ctl-wifi-realtek-ax
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-ax
depende_de: [biblioteca, controlador, realtek-wifi]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: [E-428]
zonas_protegidas: []
---

# ctl-wifi-realtek-ax

Módulo de la familia `wifi` para los Realtek 802.11ax y 802.11be; lo común está en
[realtek-wifi](realtek-wifi.md). Investigación: [I-094](../investigacion/externa/I-094.md) e
[I-137](../investigacion/externa/I-137.md) (el 8922D, en [I-136](../investigacion/externa/I-136.md)).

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
- Conformado de haz, del lado que recibe: se anuncia en VHT (para una sola estación), HE y
  EHT, y con una otra punta que conforma el MAC contesta sus sondeos con el informe del canal.
  En todos los chips; en el 8922A, en cada enlace.
- Fallos del chip (SER), por niveles: los leves los arregla el firmware y quedan dichos; los
  del MAC se curan reiniciando con él el envío y la recepción, sin perder la asociación (lo que
  estaba en vuelo se da por no entregado); si eso no termina, o el aviso es grave, el chip se
  apaga y se enciende entero. Cada aviso queda dicho con sus registros de error. Vale también
  para el 8922A y el 8922D.
- Suspender apaga el chip y reanudar lo vuelve a encender en el canal que tenía.

**RTL8922A (802.11be), por PCIe o USB: estación, punto de acceso o monitor**,
en 2,4, 5 y 6 GHz, hasta 160 MHz en 5 y 6, con HE y EHT hasta 4096-QAM. Si el ejemplar
llega a 4096-QAM lo dice el firmware: al tomar el aparato se carga, se pregunta y se apaga, y
si no contesta se anuncia hasta 1024-QAM. Carga las dos imágenes del
firmware (la del MAC y la de banda base), prepara su MAC y su enlace, carga las tablas del
archivo, sintoniza, pone la potencia con sus límites, ajusta el umbral de detección y enciende
el árbitro de antena con el Bluetooth. Las
calibraciones (DACK, continua de recepción, ganancia de envío, IQK, TSSI y DPK) las hace el
firmware y se piden con órdenes; si una no termina, queda dicho y la radio sigue. Pide
firmware 0.35.49 o posterior.

Por USB cambian el reparto de la memoria de paquetes (uno para USB 3 y otro para USB 2), el
motor, que no hay anillos (cada trama va por un punto de salida y lo recibido llega junto en
cada transferencia), los informes de entrega, que los manda el firmware mezclados con lo
recibido, y la dirección MAC. Las calibraciones esperan cuatro veces más.

Como estación de un punto Wi-Fi 7 usa **dos enlaces a la vez (MLO)**, en bandas distintas, si el
ejemplar tiene dos cadenas. El enlace de la asociación va en la primera banda base con la cadena A
y el otro en la segunda con la B, cada uno con su MAC, su puerto, su MACID, sus direcciones y su
canal; la radio se reparte al activar los enlaces y vuelve a las dos cadenas al dejar la red. Las
claves de pareja valen para los dos; las de grupo, que son de cada enlace, las descifra el
servicio. Los datos salen con el MACID principal y el chip elige el enlace; la gestión, por el que
dice el servicio. El ahorro duerme y despierta los dos. Si el segundo no se puede poner en
marcha queda dicho y la conexión sigue con uno; el punto lo da por dormido. No se usa EMLSR.

**RTL8922D (802.11be), por PCIe: estación, punto de acceso o monitor**, con un solo enlace,
en 2,4, 5 y 6 GHz hasta 80 MHz, con HE y EHT hasta 1024-QAM y por el mismo camino de red que
el 8922A ([I-136](../investigacion/externa/I-136.md)). Elige el firmware de su variante
(`rtw8922ds` para 0x892d y 0x882d, `rtw8922d` para 0x895d), la imagen y las tablas de su
parte analógica. Lo suyo (`src/be/d/`) es el encendido, el enlace y sus anillos, el MAC, la
banda base, la radio, la sintonía y sus ganancias; las calibraciones las hace su firmware con
sus órdenes. Potencia con los límites por región y del usuario. Ahorro: al dormir le da al
firmware las ganancias para oír las balizas y al despertar espera su confirmación y repone la
compensación. Cada segundo, despierto, ajusta la detección y, si la radio cambió mucho de
temperatura, vuelve a enganchar el oscilador. Los fallos del chip, la suspensión, la
reanudación y la retirada, como en los demás. Sin probar en un aparato.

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
- 8922D, no se escriben (cuánto pesan no se sabe sin probar en un aparato): las
  tablas que corrigen el envío en las QAM altas, la supresión de la espuria de 6400 MHz de
  la parte analógica 0x7060 y los ajustes de información de canal y de detección de energía.
- 8922D, Bluetooth: al firmware no se le manda la información de coexistencia (como en los
  demás) y no se cambia la recepción cuando el Bluetooth tiene antena aparte.
- 8922D, ahorro: no se le dan al firmware los parámetros avanzados de ahorro ni dónde caen
  las balizas duplicadas (se supone que van en 20 MHz).
- 8922D: un cambio de país rehace el filtro de CCK de 2,4 GHz al cambiar de canal, no antes.
- 8922D: 160 MHz, dos enlaces y 4096-QAM, que sí hace el 8922A.
- El 8922AE-VS (10ec:892b) no se reconoce. Un adaptador USB 3 que se presenta como USB 2 no
  se cambia de modo (en ningún chip).
- Conformado de haz: no se conforman haces propios (ningún chip manda sondeos); en VHT no se
  anuncia la recepción para varias estaciones a la vez, porque el módulo no recibe los grupos;
  no se deja de contestar cuando el tráfico es sobre todo de envío.
- Con dos enlaces: la caída de uno solo no la detecta el módulo (la conexión la da por perdida
  el servicio); quitar o añadir enlaces sin volver a asociarse (reconfiguración) y el reparto
  de tráfico por TID entre ellos (TTLM) no están; el ajuste de ganancia por ruido (DIG) solo
  mueve la primera banda base; un punto de acceso propio no ofrece varios enlaces.

El informe de estado físico de los 802.11be declara su largo sin los 8 bytes de la
cabecera; el de los ax, con ellos ([E-428](../errores/E-428.md)).

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware. Todo lo de arriba está escrito contra
las fuentes de I-094, I-136 e I-137 y ningún chip lo ha ejecutado.
