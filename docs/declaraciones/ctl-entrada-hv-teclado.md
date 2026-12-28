---
id: ctl-entrada-hv-teclado
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/hv-teclado
depende_de: [biblioteca, controlador, ps2]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-hv-teclado

El teclado sintético de Hyper-V (canal de VMBus), como módulo de la familia `entrada`.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Traduce los códigos del juego 1 (con E0, E1 y Pausa) a teclas por su uso de HID.
- Al dormir cierra el canal; al volver lo abre y negocia de nuevo.

## Dónde tener más cuidado
- Lo que llega del anfitrión es dato sin confianza y se lee con tope por aviso.

### Lo que falta
- Las luces del teclado: el formato de ese mensaje no está confirmado.
- Las pulsaciones que el anfitrión manda como letra Unicode (pegar texto) se descartan.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
