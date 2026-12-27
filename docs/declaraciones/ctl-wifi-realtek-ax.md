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
**RTL8852B y RTL8852BT, por PCIe o USB: interfaz de red que solo escucha (modo
monitor).** Al tomarlo lee la memoria de fábrica y lo deja apagado; al encenderlo carga el
firmware (`rtw89/`), prepara el MAC, carga las tablas de banda base, radio y NCTL que trae
el archivo, hace las calibraciones de recepción (RCK, RXDCK en cada canal y, en el 8852B,
DACK), ajusta las ganancias de recepción con lo medido en fábrica y recibe. Cambia de
canal en 2,4 y 5 GHz con 20, 40 y 80 MHz; entrega las tramas con su tasa y, si llegó el
informe de la capa física, con su señal. Rehace el encendido si el firmware avisa de que
se cayó, y suspende, reanuda y se suelta apagando el chip. No transmite nada: todos los
canales se anuncian como de solo escucha, y pedir una estación o un punto de acceso da
«no soportado».

**RTL8852A, 8852C y 8851B:** enciende el MAC, lee la memoria de fábrica, carga el
firmware, prepara el MAC y el enlace, carga las tablas de radio, apaga el chip y responde
«no soportado» contando hasta dónde llegó.

**RTL8922A y 8922D (802.11be):** se reconocen y se responde «no soportado» sin tocarlos.

## Dónde tener más cuidado
La cola de órdenes CH12 en PCIe y las secciones del archivo de firmware con juegos de
firmas: un largo mal calculado hace que el chip rechace la imagen. La sintonía para el
planificador y la banda base y los reanuda aunque algo falle en medio. Las tablas de radio
se cargan escribiendo en el chip y además mandándoselas al firmware.

### Lo que falta
Para que los 8852B y 8852BT sean estación o punto de acceso, en orden de dependencia:
- El resto de las calibraciones (IQK, DPK y TSSI, y la DACK propia del 8852BT) y el
  ajuste térmico. Sin ellas no se debe transmitir.
- Potencia de envío: tablas por tasa y límites por región (traen datos en el elemento de
  potencia del archivo de firmware y en las fuentes), y su seguimiento térmico.
- Envío: descriptores de trama, anillos de datos e informes de envío en PCIe, puntos de
  salida de datos en USB.
- Órdenes al firmware de roles, estaciones, direcciones, claves, tasas, balizas y ahorro,
  y la atención de sus avisos.
- Ganancia automática (DIG) y seguimiento de frecuencia en marcha.
- Convivencia con Bluetooth: no se configura; la antena queda como la deja el firmware.
- El ahorro de energía y el reinicio por los niveles de error del chip (hoy, ante una
  caída, se apaga y se enciende entero).

Para los demás chips:
- 8852A, 8852C y 8851B: la sintonía de canal (cada uno la suya) y con ella la interfaz.
- 8922A y 8922D: encendido, cabecera de firmware versión 1, carga y todo lo demás.
- SDIO (8852BS y compañía): el camino entero.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
