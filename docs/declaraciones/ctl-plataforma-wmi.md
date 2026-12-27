---
id: ctl-plataforma-wmi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/wmi
depende_de: [controlador, plataforma, wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-wmi

## Qué hace y qué promete
Un aparato WMI sin módulo de su marca (`wmi/*`): activa sus sucesos, los entrega como teclas
con su código y muestra sus bloques y su esquema MOF. No escribe nada ni llama métodos.

## Se toca libremente
Textos.

## No tocar sin revisar
Que no llame a `WS` ni a `WM`: sin saber qué hacen se puede dañar el equipo.

## Dónde tener más cuidado
Un módulo de marca tiene que declarar GUID concretos para ganarle a `*`.

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- Los códigos de tecla salen en crudo: traducirlos es de cada marca.
