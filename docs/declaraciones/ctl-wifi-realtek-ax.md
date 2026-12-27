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
Todavía no da una interfaz de red. En RTL8852A, 8852B, 8852BT, 8852C y 8851B, por PCIe o
USB: reconoce el aparato, enciende el MAC, lee la memoria de fábrica (MAC, placa, país),
carga el firmware (`rtw89/`), comprueba que arranca, apaga el chip y responde «no
soportado» contando lo que leyó. En RTL8922A y 8922D responde «no soportado» sin tocarlos.

## Dónde tener más cuidado
La cola de órdenes CH12 en PCIe y las secciones del archivo de firmware con juegos de
firmas: un largo mal calculado hace que el chip rechace la imagen.

### Lo que falta
Del camino completo, en orden de dependencia:
- Preparación del MAC después del firmware (memoria de paquetes definitiva, control de
  flujo, planificador, filtros de recepción).
- Órdenes y avisos del firmware (roles, estaciones, direcciones, claves, escaneo).
- Carga de las tablas de banda base, radio y NCTL que trae el archivo de firmware (la
  lectura y la selección por placa y corte están hechas).
- Cambio de canal y ancho, potencia y calibraciones (DACK, RXDCK, IQK, DPK, TSSI).
- Anillos de envío y recepción de datos en PCIe y transferencias de datos en USB.
- La interfaz `ControladorWifi`, el ahorro de energía, la convivencia con Bluetooth, el
  punto de acceso, el monitor, el reinicio y suspender y reanudar.
- Los chips 802.11be: su encendido, su formato de cabecera de firmware (versión 1) y su
  carga.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
