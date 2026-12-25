---
id: virtio
tipo: declaracion
capa: pieza
codigo: usuario/maquinas/src/virtio
depende_de: [comun, biblioteca, red, maquinas]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/maquinas/src/virtio/cola.rs#sacar_dividida
    huella: ""
    motivo: "Recorre descriptores que escribe un invitado hostil: cada límite (índice, círculo, tabla indirecta, largo total) es lo que impide que un invitado cuelgue o tumbe el monitor."
  - ruta: usuario/maquinas/src/virtio/cola.rs#sacar_empaquetada
    huella: ""
    motivo: "Igual que la dividida, con las vueltas del anillo empaquetado: un error en el avance o en `devolver` desfasa para siempre el anillo entre invitado y aparato."
  - ruta: usuario/maquinas/src/pci.rs#reubicar
    huella: ""
    motivo: "Pone y quita en el bus de la máquina los rangos que el invitado elige; dos BAR pisados no deben dejar un rango de otro quitado."
---

# virtio

El bus PCI virtual (`usuario/maquinas/src/pci.rs`) y los aparatos virtio 1.2
(`usuario/maquinas/src/virtio/`) de la caja `maquinas`, que el monitor de
máquinas virtuales pone en la máquina invitada. Es modo usuario
([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)), en Rust sin
dependencias externas ([D-029](../decisiones/D-029.md)), a partir de las
especificaciones y sin código de Linux ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). Investigación:
[I-047](../investigacion/externa/I-047.md).

## Qué hace y qué promete

**Contra qué se programa.** Solo contra `interfaz.rs`: `MemoriaInvitado`,
`Linea`, `Mensajes`, `Bus` y `AparatoVirtual`. La plataforma las implementa.
Condición para quien implemente `Bus`: no tener su candado tomado mientras
llama a un aparato (una escritura de configuración PCI mueve rangos del bus);
`Linea` y `Mensajes` no vuelven a entrar al aparato desde la llamada.

**Sobre una máquina.** `pci::Puente::en_maquina(&maquina)` usa
`plataforma::mapa` (ECAM, ventana de BAR, las líneas `GSI_PCI`) y los mensajes
de la máquina; va antes de `correr`, para que ACPI describa PCI. El reinicio de
la placa (`AparatoVirtual::reiniciar`, que el puente atiende en sus puertos)
devuelve cada función, su MSI-X y su aparato a como se agregaron.

**PCI (`pci`).** `Puente::nuevo(bus, mensajes, ConfigPuente { ecam, ventana,
lineas })` pone el mecanismo de puertos 0xCF8/0xCFC, la ventana ECAM del bus 0
y su función en 00:00.0. `agregar` da el siguiente número de aparato, coloca
los BAR dentro de la ventana con la memoria ya decodificada (como un firmware)
y sin ser maestro del bus. El invitado puede medirlos, moverlos y apagarlos;
dos que se pisen quedan sin poner hasta que alguno cambie. Lista de
capacidades, MSI-X con tabla y bits pendientes (máscara por vector y de la
función), INTx por cuatro líneas compartidas, y sin MSI ni mensajes si no es
maestro. `apagar` quita todo del bus.

**Transporte (`virtio::Transporte<M>`).** Solo el formato moderno: capacidades
común, aviso, registro de interrupción, configuración propia y ventana de
acceso por configuración; BAR 0 de 16 KiB y BAR 1 de MSI-X (un vector más que
colas). Negocia `VERSION_1` (obligatoria), indirectos, índice de evento, colas
empaquetadas y reinicio de cola. Las colas se atienden en el hilo que avisa;
las tramas y lo demás que sale del aparato se hace con su candado suelto. El
aparato solo toca la memoria con `DRIVER_OK`, siendo maestro y sin fallos.

**Invitado hostil.** Índice o cabeza fuera de rango, cadena en círculo o más
larga que la cola, indirecta mal formada o anidada, legible después de
escribible, más de 4 GiB, direcciones fuera de la memoria, cola de tamaño o
alineación inválidos y peticiones sin cabecera o sin estado dejan el aparato
en `NEEDS_RESET`, con la causa en `causa()` y en el `Registro` que dio el
monitor ([D-035](../decisiones/D-035.md)), y avisan cambio de configuración.
El reinicio lo devuelve a nuevo. Ninguna reserva de memoria del monitor la
decide sin tope un número del invitado.

**Aparatos** (cada uno un `Modelo`):

| Módulo | Tipo | Qué da |
|---|---|---|
| `bloque` | 2 | Sobre `Box<dyn AparatoBloques + Send>`: leer, escribir, vaciar, identificador, escribir ceros, descartar, solo lectura; sectores de 512 sobre bloques de cualquier tamaño. Un error del disco es estado `IOERR` y queda en `ultimo_error`. Descartar solo comprueba el rango: la interfaz de bloques no tiene recorte y el protocolo deja el contenido sin definir. |
| `red` | 1 | Recepción, envío y control (promiscuo, grupos, tabla de direcciones, cambio de dirección), unión de búferes, MTU y enlace; sin descargas. Hasta 256 tramas esperan búferes. |
| `enlace` | — | `Conmutador` entre máquinas (aprende direcciones) y `SalidaRed`, que registra una interfaz externa en el servicio [red](red.md); un hilo del monitor llama a `SalidaRed::atender`. |
| `consola` | 3 | Un puerto, tamaño de ventana y escritura de emergencia; `tomar_salida`, `teclear`, `cambiar_tamano`. |
| `entropia` | 4 | Azar del núcleo (u otra `Fuente`). |
| `globo` | 5 | `pedir` páginas; inflar y desinflar; estadísticas (`pedir_estadisticas`); informe de libres y pista de libres (`pedir_libres`); avisos en `AvisoMemoria`. |
| `entrada` | 18 | Teclado, ratón relativo o tableta absoluta; luces. |
| `video` | 16 | 2D: recursos, respaldo, transferencia, salidas, cursor, cercas, cambio de modo; el cliente lee `superficie` y `cursor`. Sin EDID, 3D ni conjuntos de capacidades. Tope de 256 MiB de recursos. |
| `vsock` | 19 | Conexiones de flujo en los dos sentidos con créditos: `escuchar`, `aceptar`, `llamar`, `enviar`, `recibir`, `cerrar`, `estado`. |

**Lo que no hay.** virtio-fs: FUSE trabaja con nodos que siguen vivos al
renombrarse o borrarse y el servicio `archivos` trabaja con rutas; no se puede
dar completo y correcto. Tampoco el transporte antiguo (0.9), PCI con más de un
bus, puentes PCI, BAR de puertos ni MSI (sí MSI-X).

## Se toca libremente
Un aparato nuevo (otro `Modelo`), características opcionales de uno existente,
los topes de cada aparato.

## No tocar sin revisar
- `cola.rs#sacar_dividida` y `#sacar_empaquetada`: son la frontera con el
  invitado; quitar un límite deja que cuelgue o tumbe el monitor.
- `pci.rs#reubicar`: maneja los rangos del bus que elige el invitado.

## Dónde tener más cuidado
- Orden de candados: el de un aparato puede tomar el de su función PCI, nunca
  al revés; el de un aparato nunca se tiene mientras se llama a otro aparato
  (`pendiente`).
- El índice de evento: si faltan búferes hay que pedir aviso desde el índice
  disponible actual (`esperar_mas`), no desde el último sacado, o el conductor
  no vuelve a avisar.
- Los números de cola del globo se corren según lo negociado.

## Pruebas
`inicio`, sección «aparatos virtuales: PCI y virtio»
(`pruebas/maquinas_virtio.rs`): un conductor en Rust hace de invitado sobre una
memoria, un bus, un buzón de MSI y una línea de prueba. PCI (puente, ECAM igual
a puertos, medir y mover un BAR, ventana de acceso, apagar); bloque con colas
divididas y empaquetadas y solo lectura; MSI-X enmascarado, índice de evento,
INTx y reinicio de cola; red entre dos máquinas; consola y azar; globo;
teclado y tableta; gráficos; vsock; y trece ataques de un invitado hostil, que
comprueban causa, disco intacto y que tras reiniciar vuelve a trabajar.
Además, dos invitados propios de 32 bits (en `global_asm!`) sobre una máquina
virtual completa: uno encuentra virtio-blk por PCI, escribe y lee un sector y
recibe las interrupciones MSI-X; otro manda una trama por virtio-net y recibe
la respuesta. Sin SVM ni VT-x salen como no soportados. No toca ningún disco.
