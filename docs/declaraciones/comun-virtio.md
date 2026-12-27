---
id: comun-virtio
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/virtio/
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-061]
errores: []
zonas_protegidas: []
---

# comun-virtio

## Qué hace y qué promete
Lo común de los controladores virtio del lado del huésped (virtio 1.3), sobre el trait `AparatoVirtio`; vale por cualquier transporte. Fuentes: [I-084](../investigacion/externa/I-084.md). El lado contrario (Nuvarok como anfitrión) es [virtio](virtio.md).

Interfaz pública:
- `negociar(aparato, deseadas, requeridas) -> características`: reinicia, acepta las de transporte más las pedidas y falla si falta una requerida. `f::*` son las de transporte.
- `config8/16/32/64(aparato, d)`: la configuración propia, sin mezclar versiones (lo garantiza el transporte).
- `Cola::crear(aparato, dma, numero, características, deseado)`, `activar(aparato, avisos, aviso)`, `poner(&[Trozo], ficha)`, `avisar_si_hace_falta(aparato)`, `usado() -> Usado{ficha, largo}`, `hay_usados()`, `pedir_avisos() -> bool`, `callar()`, `vaciar() -> fichas`, `rota()`, `libres()`, `en_vuelo()`, `tamano()`, `numero()`.
- `Trozo{bus, largo, escribe}`: los que escribe el aparato van al final de la cadena.

Colas divididas (con la disposición antigua, que sirve también a los modernos) y empacadas; descriptores indirectos (hasta 20 trozos por cadena, en colas de hasta 1024); `EVENT_IDX` en las dos.

El orden de arranque es: `negociar`, `Cola::crear` y `activar` de cada cola, `aparato.listo()`, poner búferes y avisar.

## Se toca libremente
Los tamaños de las tablas indirectas.

## No tocar sin revisar
- La firma pública: la usan módulos de varias familias.
- El orden de escritura y sus barreras (descriptores, `publicar`, índice o banderas de la cabeza).

## Dónde tener más cuidado
- Lo que escribe el aparato no se cree: un identificador que no estaba pendiente deja la cola `rota`, y solo se sale reiniciando el aparato y llamando a `vaciar`.
- `vaciar` exige que el aparato ya no use la cola.
- El largo de `Usado` es el que dice el aparato: hay que acotarlo al del búfer.
- Un aparato antiguo (sin `VERSION_1`) usa el tamaño de cola que dice él.

## Lo que falta
- `VIRTIO_F_IN_ORDER`, `NOTIFICATION_DATA` y `NOTIF_CONFIG_DATA`: no se negocian.

## Pruebas
Ninguna: hace falta un anfitrión virtio.
