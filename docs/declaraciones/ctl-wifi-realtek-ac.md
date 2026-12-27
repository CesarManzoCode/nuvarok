---
id: ctl-wifi-realtek-ac
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-ac
depende_de: [biblioteca, controlador, realtek-wifi]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-wifi-realtek-ac

Módulo de la familia `wifi` para los Realtek 802.11ac; lo común está en
[realtek-wifi](realtek-wifi.md). Investigación: [I-094](../investigacion/externa/I-094.md).

## Qué hace y qué promete
RTL8822B, RTL8822C, RTL8821C, RTL8723D, RTL8703B, RTL8814A (por PCIe, USB o SDIO según
donde exista cada uno) y RTL8812A y RTL8821A/8811A (solo USB): encendido, firmware
(`rtw88/`), memoria de fábrica, tablas de banda base y radio, canales y anchos, límites
de potencia, envío por colas con agregación y tasas elegidas por el firmware, recepción,
claves en el chip, estación y punto de acceso, monitor, ahorro LPS, reinicio ante un
firmware colgado, suspender, reanudar y desconexión. Calibración I/Q: 8822B, 8822C y
8821C por el firmware y la continua del 8822C y la I/Q del 8814A por el controlador.
Reparto fijo de antena con Bluetooth en 8822B, 8822C y 8821C. El 8814A se usa con dos
flujos espaciales.

## Dónde tener más cuidado
El orden del encendido y de la carga del firmware, y las tablas por condición: con una
placa mal leída se cargan ganancias de otra.

### Lo que falta
- Calibración I/Q de RTL8723D, RTL8703B, RTL8812A y RTL8821A: se usan sin ella, con más
  error de modulación, sobre todo en tasas altas y 5 GHz.
- En los 8723, el filtro del espurio según el canal; en el 8814A, el tercer flujo.
- Calibraciones DPK y GAPK; no se guarda el resultado de la calibración de continua del
  8822C para no repetirla.
- Compensación de potencia por temperatura fuera de 8822B, 8822C y 8821C.
- Ajustes dinámicos según la señal (ganancia inicial, umbral de CCK, máscara de tasas).
- Formación de haces.
- Convivencia con Bluetooth en RTL8723D, RTL8703B, RTL8812A y RTL8821A; en los demás,
  solo el reparto fijo.
- Fijar la potencia a mano, escaneo por el chip, apagado IPS automático e interruptor de
  radio.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
