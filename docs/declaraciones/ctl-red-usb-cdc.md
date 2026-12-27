---
id: ctl-red-usb-cdc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/usb-cdc
depende_de: [red-usb, controlador]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-usb-cdc

## Qué hace y qué promete
CDC-ECM, CDC-NCM (NTB16), CDC-EEM y RNDIS por sus clases. No reclama las formas
de RNDIS de Android (`e0/01/03`, `02/02/ff`): las atiende el servicio `usb`,
como hasta ahora.

## Se toca libremente
Los cuatro protocolos, contra su norma.

## No tocar sin revisar
No tiene zonas protegidas. Las reglas no deben alcanzar las del RNDIS interno.

## Dónde tener más cuidado
- Las tablas de un NTB recibido son datos del aparato: todo desplazamiento se
  comprueba.

## Pruebas
Ninguna automática; nada probado en hardware. Fuentes en
[I-105](../investigacion/externa/I-105.md).

### Lo que falta
- Sin sumas, TSO, VLAN ni despertar: las clases no lo dan de forma común; se
  contesta `NoSoportado`.
- NCM sin NTB32 ni CRC por trama.
