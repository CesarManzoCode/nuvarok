---
id: controladores-gpio
tipo: declaracion
capa: pieza
codigo: [usuario/controladores/buses/gpio-intel, usuario/controladores/buses/gpio-amd, usuario/controladores-comun/buses/src/gpio.rs]
depende_de: [controlador, biblioteca, paquete-controladores, acpi]
decisiones: [D-011, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/buses/gpio-intel/src/tablas.rs#MODELOS
    huella: ""
    motivo: "Une el número de pin del ACPI con su registro: un error mueve otra línea de la placa."
---

# controladores-gpio

## Qué hace y qué promete
`Gpio` con dueño por línea, tiro, rebote e interrupciones (`comun-buses::gpio`).
- `gpio-intel`: chipsets con comunidades (`INT344B` a Meteor/Arrow Lake, Broxton, Gemini Lake, Jasper, Elkhart, Lakefield y los de servidor), Bay Trail, Cherry Trail y Lynx Point. Respeta propietario del pad y modo ACPI; comprueba cada escritura y dice si el pad está bloqueado.
- `gpio-amd`: `AMDI0030`, `AMDI0031`, `AMDI0033`, `AMD0030`.

## Se toca libremente
Textos y descripción.

## No tocar sin revisar
Las tablas de pines.

## Dónde tener más cuidado
Las líneas por nivel quedan cerradas hasta `confirmar`; una interrupción que nadie pidió se cierra.

## Lo que falta
- Lunar Lake y Panther Lake (`INTC105F`): su disposición va en nodos `_DSD` que `AparatoAcpi` no deja recorrer; ninguna regla los toma.
- AMD: el banco remoto (líneas 256 en adelante) no se maneja.
- Sin rebote en Bay Trail, Cherry Trail ni Lynx Point (`NoSoportado`); Lynx Point no interrumpe en los dos flancos.
- Entregar al núcleo las `GpioInt` de `_CRS` es del servicio de buses.

## Pruebas
Sin ejecutar ni compilar todavía (2026-12-25): no hay pruebas automáticas ni se ha probado en ninguna máquina. Fuentes y datos: I-066.
