---
id: plataforma
tipo: declaracion
capa: pieza
codigo: usuario/buses/src/plataforma.rs
depende_de: [buses, controlador, catalogo, anfitrion, administrador, biblioteca, wmi]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-061]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/buses/src/plataforma/concesion.rs#para
    huella: ""
    motivo: "Qué memoria física se concede al que maneja un aparato del ACPI. Conceder de más deja que un módulo escriba en cualquier parte de la máquina."
  - ruta: usuario/buses/src/plataforma/ventiladores.rs#decidir
    huella: ""
    motivo: "Decide cuánto gira cada ventilador. Un error deja el equipo sin enfriar."
  - ruta: usuario/buses/src/plataforma/rescate.rs#rescatar
    huella: ""
    motivo: "Devuelve los ventiladores cuando el proceso muere. Corre en el manejador de pánico: no puede reservar memoria ni tomar candados."
---

# plataforma

La familia de lo que es del equipo y no de un bus ni de un periférico: batería y cargador,
tapa y botones, brillo, luces, sensores y ventiladores, perfiles, límites de carga,
vigilantes, TPM, IPMI, huella y aceleradores. La aloja [buses](buses.md) en su propio hilo.
Investigación: [I-083](../investigacion/externa/I-083.md).

## Qué hace y qué promete

### Partes
| Archivo | Para qué |
|---|---|
| `usuario/controlador/src/familias/plataforma.rs` | el trait de la familia y sus datos |
| `plataforma.rs` | el hilo: aparatos, partes, clientes, suspensión, órdenes de texto |
| `plataforma/protocolo.rs` | el protocolo y el `Cliente` |
| `plataforma/ventiladores.rs` | curvas, zonas térmicas y protección |
| `plataforma/hallazgo.rs` | lo que no sale de la lista del administrador |
| `plataforma/chipset.rs` | Super I/O, vigilantes, BMC de SMBIOS y temperatura de Intel, con sus concesiones |
| `plataforma/concesion.rs` | lo concedido: la memoria del TPM, el controlador embebido, el SMBIOS y puertos |
| `plataforma/hijos.rs` | los aparatos que un controlador publica para otro servicio |
| `plataforma/rescate.rs` | lo que se devuelve al firmware si el proceso muere |

### Controladores
Cada uno (`ControladorPlataforma`) tiene partes de una clase (`Clase`); cada parte se lee
(`leer`) y, si admite órdenes, las recibe (`ordenar`); lo que pasa solo llega como `Suceso`.
Módulos escritos: [batería y adaptador](ctl-plataforma-bateria-acpi.md),
[tapa y botones](ctl-plataforma-tapa-botones.md), [brillo](ctl-plataforma-brillo-acpi.md),
[térmica](ctl-plataforma-termica-acpi.md), [WMI](ctl-plataforma-wmi.md),
[TPM](ctl-plataforma-tpm.md), [Nuvoton](ctl-plataforma-nuvoton.md), [ITE](ctl-plataforma-ite.md),
[Fintek](ctl-plataforma-fintek.md), [sensores I²C](ctl-plataforma-sensores-i2c.md),
[procesador](ctl-plataforma-sensores-cpu.md), [movimiento y luz](ctl-plataforma-movimiento-luz.md),
[vigilantes](ctl-plataforma-vigilantes.md), [IPMI](ctl-plataforma-ipmi.md) y
[luces](ctl-plataforma-rgb.md).

### Lo que se busca aparte
Las salidas de vídeo con `_BCL` (`acpi-ambito/salida-de-video`), las zonas térmicas de DSDT y
SSDT (`acpi-ambito/zona-termica`) y los aparatos WMI, que se eligen por sus GUID (`wmi/…`).

### Política
- **Ventiladores**: gana lo que pida más entre las zonas (`_ACx`) y el usuario (valor fijo o
  curva sobre un sensor). Sin quien pida, al firmware. A 5 °C de la crítica (o a 90 °C sin
  ella), al máximo. Al dormir vuelven al firmware; si el proceso entra en pánico, el rescate
  los devuelve o los pone al máximo.
- **Batería**: aviso a 20 % y a 5 % descargando, y `_BTP` en el nivel siguiente.
- **Brillo**: las teclas lo suben y bajan salvo que el firmware ya lo haya cambiado; se
  repone al despertar.
- **Vigilante**: `cuidar` hace que el servicio dé los latidos.

No decide qué hacen la tapa ni el botón (`politica-energia`) ni la temperatura pasiva y
crítica (núcleo).

### Quien la usa
`buses::Cliente::conectar_familia("plataforma")` y `plataforma::Cliente`: `listar`, `leer`,
`ordenar`, `suscribir` (avisos) y `curva`. Una parte es un número de 32 bits que vale
mientras su aparato siga. La clase `Interruptor` es lo que se pone o se quita (`interruptor E.P si|no`). Las órdenes de TPM e IPMI van en un hilo aparte. En texto:
`plataforma ayuda`.

### Cómo se agrega un aparato de plataforma
1. Un módulo en `usuario/controladores/plataforma/<nombre>`: `controlador::modulo!` con
   `familia: Plataforma`, `ControladorPlataforma` (lo mínimo: `partes` y `leer`) y `Comun`.
   Entra solo a la construcción.
2. Se elige por `Regla::acpi("<_HID, _CID o compatible>")`, por `Regla::otro("wmi",
   "<GUID>")` o, si necesita memoria de una tabla, por `Regla::otro("acpi-concedido",
   "<_HID>")`.
3. Sus partes usan las clases que hay: entonces no cambian ni el trait ni el servicio. Una
   clase nueva toca el trait, `protocolo.rs` y, si tiene política, `plataforma.rs`.
4. Si toma algo del firmware (un ventilador en manual), `rescate` dice cómo devolverlo.
5. `Regla::otro("equipo", "<Fabricante>*")` elige por el SMBIOS. Lo que un controlador
   publique (`hijos`) sale en el administrador y quien lo toma habla por `controlador::remoto::hid`.
6. Uno de una marca por WMI usa [wmi](wmi.md) y declara los GUID de sus bloques.

## Se toca libremente
Textos, órdenes de texto, plazos y niveles de aviso.

## No tocar sin revisar
- La concesión: memoria solo para lo del TPM (la ventana fija y lo que nombra `TPM2`). El controlador embebido y el SMBIOS, solo a los identificadores de `CON_EMBEBIDO` y a los equipos de `EQUIPOS_CON_EMBEBIDO`, sin memoria; con él un módulo escribe cualquier registro del controlador. Puertos, solo los tres rangos de las Framework a ese equipo.
- La decisión de los ventiladores: una zona ilegible que ya había pedido enfriar pide el
  máximo; una curva sin sensor no manda nada.
- El rescate: huecos fijos, sin reservar memoria.

## Dónde tener más cuidado
- Un controlador con una orden larga está `ocupado`: no preguntarle desde el hilo.
- Los números de parte no se repiten mientras el proceso vive.

## Pruebas
Ninguna: nada se compiló ni se probó.

## Lo que falta
- `PideSoltar` / `Soltado` lo atiende un solo cliente (`sistema`); si otro suscriptor contestara primero, valdría su respuesta.
- Módulos: luces y RGB, sensores sueltos, sensores de movimiento, luz y proximidad, perfiles,
  límites de carga, teclas especiales, vigilantes, IPMI, huella, aceleradores y los de cada
  marca. El trait y el protocolo ya tienen sus clases y órdenes; hoy no hay quien las
  conteste.
- Las salidas de vídeo, las zonas térmicas y los WMI solo se buscan si `buses` ya arrancó por
  otro aparato suyo.
- Los aparatos hallados aparte no se reintentan si no arrancan.
- Un fallo de memoria que mata al proceso no pasa por el rescate.
- Un aparato USB (huella) no se puede tomar por el canal de la familia.
