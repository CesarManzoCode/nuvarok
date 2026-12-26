---
id: usbc
tipo: declaracion
capa: pieza
codigo: usuario/usb-pd, usuario/controlador/src/familias/usbc.rs, usuario/controladores-comun/ucsi, usuario/controladores-comun/tcpc, usuario/controladores/usbc, usuario/buses/src/usbc.rs
depende_de: [controlador, catalogo]
decisiones: [D-011, D-017, D-021, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/usb-pd/src/pdo.rs#elegir
    huella: ""
    motivo: decide cuánta tensión y corriente se piden al cargador
  - ruta: usuario/controladores-comun/tcpc/src/limites.rs
    huella: ""
    motivo: de ahí sale lo que el equipo dice aguantar y entregar
---

# usbc

Puertos USB-C: UCSI, controladores de puerto (TCPC) y USB Power Delivery. Fuentes en
[I-068](../investigacion/externa/I-068.md).

## Qué hace y qué promete

### Partes
| Parte | Qué es |
|---|---|
| `usuario/usb-pd` | Pila Power Delivery 3.2 sin E/S: mensajes, PDO, VDM, plazos y máquina de políticas de fuente y sumidero. Recibe mensajes y tiempo; devuelve `Accion`es. |
| `familias/usbc.rs` | Familia `usbc`: `ControladorUsbc` (puertos, capacidad, estado, avisos, `Orden`). |
| `controladores-comun/ucsi` | UCSI 1.x a 3.0 sobre un `Transporte` (buzón por ACPI o por I²C). |
| `controladores-comun/tcpc` | Puerto TCPC: CC, orientación, VBUS, límites del equipo; une un `Fisico` con `usb-pd`. Registros TCPCI con ganchos para lo propio de cada chip. |
| `buses/src/usbc.rs` | Lado del servicio: un hilo por aparato, sucesos, órdenes del usuario en texto, suspensión y retiro. |

### Módulos
| Módulo | Aparato | Regla |
|---|---|---|
| `ctl-usbc-ucsi-acpi` | PPM de UCSI por ACPI, con `_DSM` | `PNP0CA0`, `USBC000` |
| `ctl-usbc-ccgx` | Cypress/Infineon CCGx, UCSI por I²C | `cypress,cypd4226`, `i2c/ccgx-ucsi` |
| `ctl-usbc-tcpci` | TCPCI genérico | `nxp,ptn5110`, `tcpci`, `i2c/tcpci` |
| `ctl-usbc-rt1711h` | Richtek RT1711H, RT1715; ET7304 | sus `compatible`, `i2c/…` |
| `ctl-usbc-fusb302` | onsemi FUSB302 | `fcs,fusb302`, `i2c/fusb302` |
| `ctl-usbc-tps6598x` | TI TPS6598x (PD en el chip) | `INT3515`, `ti,tps6598x`, `i2c/tps6598x` |

### Promesas eléctricas
- Como sumidero no se pide más de lo que el equipo declara en ACPI, ni por tensión ni
  en total. Sin declaración: 5 V y 500 mA.
- Como fuente, los TCPC solo entregan 5 V.
- El FUSB302 es fuente solo si la placa declara `vbus-gpios` y `source-pdos`.
- Cambiar papeles, modos o renegociar es pedido del usuario y no pasa de esos límites.
- DisplayPort por un TCPC se entra solo cuando el usuario lo pide.

### Desde el servicio
`ServicioUsbc::iniciar`, `identidad`, `candidato`, `agregar`, `retirar`, `lista`,
`ordenar`, `describir`, `novedades`, `suspender`, `reanudar`, `orden_texto` (`ayuda`
lista las órdenes).

## Se toca libremente
Textos, órdenes del usuario, reglas de los módulos y lo que se describe de cada chip.

## No tocar sin revisar
Las dos zonas protegidas: un error ahí daña el equipo. La primera elige el PDO que se
pide; la segunda lee del ACPI los topes de esa elección.

## Dónde tener más cuidado
- Los plazos de Power Delivery son de milisegundos: el hilo del aparato no hace otra
  cosa que atenderlo.
- Todo largo y contador que llega de un chip o del cargador se comprueba.
- La familia va en la huella: cambiarla reconstruye todos los módulos.

## Lo que falta
Nada de esto se compiló ni se probó con aparatos.
- ANX74xx: sin documentación pública de registros; si cumple TCPCI y se lo declara así,
  lo toma `tcpci`.
- FUSB302: sin `vbus-gpios` es solo sumidero y sin VCONN. Alternando, no ve un
  accesorio de audio (solo detiene la alternancia una `Rd`).
- TCPC: no entran en Thunderbolt ni USB4 (la pila sabe `Enter_USB` y el modo TBT), no
  preguntan los modos del cable (`SOP'`), y nada conmuta el video ni avisa a la parte
  gráfica: la pantalla solo se informa.
- Pila PD: sin `FR_Swap`, EPR como fuente, `Data_Reset` ni las capacidades extendidas
  (contesta `Not_Supported`); las capacidades de sumidero en EPR llevan solo los PDO SPR.
- Los límites del ACPI se leen del `_DSD` del aparato, no del nodo hijo `connector`.
- UCSI: la especificación no tiene orden para canjear VCONN, y su renegociación
  (`SET_POWER_LEVEL`) acota potencia, no tensión: ambas cosas contestan error. Sin
  `SET_CCOM`, `SET_SINK_PATH`, `SET_USB`, `SET_PDOS`, VDO de Attention, actualización de
  firmware ni lecturas de potencia de 2.1. Cable y modos dependen de lo que ofrezca el PPM.
- CCGx: sin actualizar firmware (en cargador de arranque da error); sin interrupción no
  consulta periódicamente y solo ve cambios al ocurrir otros avisos.
- TPS6598x: sin cargar parches (en `BOOT` o `PTCH` da error), de los modos solo ve DP y
  TBT activos, sin reinicio suave ni renegociación; al suspender solo enmascara sus
  interrupciones. Con varias direcciones I²C, el bus debe publicar cada una.

## Pruebas
No hay.
