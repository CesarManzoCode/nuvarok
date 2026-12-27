---
id: ctl-entrada-hid-sam
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/hid-sam
depende_de: [controlador, hid, ctl-plataforma-surface]
decisiones: [D-021, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-hid-sam

## Qué hace y qué promete
El teclado y el panel táctil de las Surface que publica [surface](ctl-plataforma-surface.md)
en el bus `sam-hid`: habla por su canal con los pedidos de `controlador::remoto::hid` y
los interpreta la biblioteca [hid](hid.md).

## Se toca libremente
Plazos y textos.

## No tocar sin revisar
El protocolo del canal es de `controlador::remoto::hid`: cambiarlo exige cambiar quien publica.

## Dónde tener más cuidado
Los informes que llegan mientras se espera una respuesta se guardan y se entregan en la vuelta siguiente.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-27).

## Lo que falta
- Nada propio; lo del aparato está en la declaración de surface.
