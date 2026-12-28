---
id: usb4
tipo: declaracion
capa: pieza
codigo: usuario/usb4
depende_de: [biblioteca, controlador, cripto, red, aparatos, acpi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035]
errores: [E-430]
zonas_protegidas:
  - ruta: usuario/usb4/src/seguridad.rs#decidir
    huella: ""
    motivo: "Decide a qué aparato se le da PCIe sin preguntar. PCIe es DMA: aflojarla deja leer toda la memoria a lo que se conecte cuando no hay IOMMU."
  - ruta: usuario/usb4/src/rutas.rs#encender_camino
    huella: ""
    motivo: "El orden (del final al principio), los búferes y los números de salto. Otro orden manda tramas a donde no hay quien las reciba y traba el enlace entero."
  - ruta: usuario/controladores-comun/nhi/src/cola.rs#escribir
    huella: ""
    motivo: "El orden al escribir un descriptor con DMA y su largo: de otra forma el aparato lee uno a medias o escribe fuera del búfer."
---

# usb4

USB4 v1 y v2 y Thunderbolt 3, 4 y 5 en modo usuario. Investigación:
[I-067](../investigacion/externa/I-067.md).

| Parte | Dónde |
|---|---|
| Trait de la familia `thunderbolt` | `usuario/controlador/src/familias/thunderbolt.rs` |
| NHI: anillos, avisos, energía, buzón del firmware | `usuario/controladores-comun/nhi` |
| Módulos `intel-discreto`, `intel-integrado`, `generico` | `usuario/controladores/thunderbolt/` |
| Dominio: enrutadores, túneles, seguridad, otros equipos | `usuario/usb4` |
| Hilo dentro del servicio de buses | `usuario/buses/src/thunderbolt.rs` |

## Qué hace y qué promete
- **Un `Dominio` por NHI.** No toca el hardware: habla por el trait. `atender` recibe
  avisos, `avanzar` trabaja, `proximo` dice cuándo volver y `novedad` qué pasó. Toda
  espera tiene plazo.
- **Quién administra.** Por omisión, el sistema. Si el firmware del equipo no cedió el
  USB4 (`_OSC`) y el chip tiene firmware que administra, ese (`icm`).
- **Túneles** PCIe, DisplayPort (con reparto de ancho), USB 3 (Gen X y Gen T) y tramas
  entre equipos. Adopta los que dejó el firmware del equipo. El de PCIe solo hace
  aparecer el puente: lo demás es la conexión en caliente de [aparatos](aparatos.md).
- **Enlaces**: une carriles, reloj común, CL0s, CL1 y CL2, y asimétrico en v2. Lee la
  versión de la NVM de enrutadores y retimers; no la escribe.
- **Permisos.** Solo PCIe los necesita; monitores y USB funcionan siempre. `Automatica`
  (por omisión) lo da si la IOMMU aísla, si ya estaba permitido o si venía del
  arranque; si no, avisa y espera. El usuario puede aceptar todo, preguntar siempre,
  exigir llave o quitar PCIe. Lo decidido se guarda si hay un `Guardado`.
- **Red entre equipos**: aparece como una interfaz más de [red](red.md). Los paquetes
  mayores que su MTU se parten al recibirlos.
- **Dormir y despertar**: conserva los túneles; si la cadena cambió, la rehace.

### Órdenes
`aparatos`, `permitir ID [siempre|llave]`, `negar ID`, `olvidar ID`, `politica …`,
`opcion … si|no`, `nombre TEXTO`, `diario`. `ID` puede ser el comienzo del identificador.

### Lo que da el anfitrión
`thunderbolt::preparar(Externas)` antes de `servir`: canal de red, `Guardado`, opciones,
nombre y si la IOMMU traduce a una función. Todo es opcional. El recurso `acpi` llega
entre los del servicio; sin él se supone cedido el USB4.

El `Guardado` del disco (2026-12-28, escrito, sin compilar ni probar) lee y
escribe en un hilo aparte (`thunderbolt-guardado`), porque `archivos` puede estar
detenido en un disco o una red que llegan por Thunderbolt y este hilo es el que
los conecta. Lo arma el hilo de la familia con la conexión con `archivos` que [sistema](sistema.md) le da a
[buses](buses.md) (`ALMACEN` `thunderbolt`, solo conexiones sin límite ni marca):
`/sistema/thunderbolt/autorizaciones`, `0o600`, por identificador de aparato. Al
llegar se junta con lo decidido antes, que vale más; se quita PCIe a lo conectado
que estaba negado y se vuelve a mirar lo que esperaba permiso. Las órdenes esperan a lo
leído, una orden se contesta ya guardada
(con el fallo si no se pudo) y antes de dormir se espera 1 s a lo pendiente. Si no se puede
leer, no se pisa. `olvidar ID` lo borra.

## Se toca libremente
Textos, órdenes, identificadores nuevos en los módulos y rarezas de aparatos.

## No tocar sin revisar
Las tres zonas protegidas.

## Dónde tener más cuidado
- Todo lo que llega por el cable es ajeno: largos, índices y rutas se acotan.
- Desconectar es normal en cualquier punto: un `Ausente` no es una falla que avisar.
- `Dominio::avanzar` puede esperar a un enrutador: por eso corre en su propio hilo.

### Lo que falta
| Qué | Qué pasa hoy |
|---|---|
| Thunderbolt 1 y 2 como controlador del equipo | No hay módulo: el aparato queda sin controlador. Sí se aceptan conectados a uno más nuevo |
| Escribir la NVM | No se ofrece |
| Poner en marcha un firmware ICM detenido | Administra el sistema |
| Lista de aparatos permitidos antes del arranque | No se lee ni se escribe |
| Llave cuando administra el sistema | Solo el firmware la puede comprobar: se avisa y se pregunta |
| Permisos con el firmware de Ice Lake a Meteor Lake | Ese firmware no pregunta: da PCIe solo |
| Negar PCIe ya dado por el firmware | Vale desde la próxima conexión |
| Medir márgenes de los carriles, energía de retimers por `_DSM` | No se hace |
| Monitor directo en un Barlow Ridge dormido, energía forzada de la base Dell WD19TB | No se manejan |
| Saber si la suspensión será S3 o reposo activo | Se supone S3 si el firmware tiene `\_S3` |
| Saber si la IOMMU aísla | Lo dice el anfitrión; sin él se supone que no y se pregunta |
| DROM de Apple en variables EFI | Se lee la del chip |

## Pruebas
Ninguna: no se ha compilado ni corrido, ni hay USB4 en la máquina de César. Los
datos de hardware se cotejaron con las fuentes de I-067.
