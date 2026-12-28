---
id: ctl-plataforma-framework
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/framework
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-framework

## Qué hace y qué promete
Framework. Con AMD o Core Ultra, por los puertos del controlador: temperaturas y giro (solo lectura), tapa, luz del teclado y límite de carga. Con Intel de 11.ª a 13.ª, por el controlador embebido del ACPI: temperaturas, giros, tapa, luz del teclado y ventilador. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Los puertos son fijos (0x200, 0x800, 0xE00) y el firmware no los pone en `_CRS`: se piden a la concesión, que solo los da al equipo Framework.
En Intel el ventilador se manda escribiendo en el controlador; el rescate lo devuelve al firmware.
Se elige por el equipo (`Framework*`), una sola vez; el camino sale del producto que dice el SMBIOS.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- El límite de carga de las Intel (chip MEC) no se ha probado en un equipo; depende de que el mutex `ECMT` esté en el aparato del controlador embebido.
- Con AMD o Core Ultra: mando del ventilador y avisos de la tapa.
- Con Intel de 11.ª a 13.ª: límite de carga (no está en el espacio del controlador que da el ACPI).
