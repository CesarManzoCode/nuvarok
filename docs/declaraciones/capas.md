---
id: capas
tipo: declaracion
capa: pieza
codigo: usuario/capas
depende_de: [comun, biblioteca, cripto, cifrado, raid, volumenes, disco, usb]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045]
errores: [E-196]
zonas_protegidas:
  - ruta: usuario/capas/src/operaciones.rs#libres
    huella: ""
    motivo: "Es lo único que impide que dos capas usen el mismo nodo y se escriban una encima de la otra."
  - ruta: usuario/capas/src/operaciones.rs#agregar_base
    huella: ""
    motivo: "Admite las bases: sin escritura si no se pide, y ninguna que pise a otra."
  - ruta: usuario/capas/src/operaciones.rs#cerrar_nodo
    huella: ""
    motivo: "Orden de cierre: nada se cierra con algo encima ni sin haber vaciado."
---

# capas

Servicio de modo usuario que arma cifrado, RAID y volúmenes lógicos encima de
aparatos de bloques, en cualquier orden, y ofrece el resultado con el mismo
protocolo que `disco`. Investigación: [I-044](../investigacion/propia/I-044.md).

## Qué hace y qué promete

- **Bases**: un disco o partición de `disco`, un rango de un almacén de `usb`
  o un objeto de memoria. Quien las agrega entrega la conexión o la memoria: el
  servicio no tiene aparatos propios. Sin pedir escritura son de solo lectura;
  dos bases que se pisan no se admiten.
- **Nodos**: base, cifrado abierto, conjunto RAID, grupo y volumen abierto.
  Cada uno dice sobre cuáles está (`ARBOL`). Un nodo con algo encima no se
  ofrece, no se vuelve a usar y no se cierra (`Ocupado`); como `LISTAR` no lo
  da, `disco::Cliente` lo ve como `NoEncontrado`.
- **Protocolo de `disco`**: `LISTAR`, `IDENTIFICAR`, `PARTICIONES`, `LEER`,
  `ESCRIBIR`, `VACIAR`, `CONECTAR`, `LEER_MEMORIA`, `ESCRIBIR_MEMORIA`,
  `ERRORES` y `ENERGIA` sobre los nodos ofrecidos; el número de disco es el del
  nodo, así que `disco::Cliente` sirve sin cambios.
- **Operaciones propias** (desde la 100) y `capas::Cliente`: agregar y cerrar,
  reconocer, formatear/abrir cifrado y sus claves, crear/armar RAID y sus
  operaciones, grupos y volúmenes, avance, sincronizar y apagar.
- **RAID del firmware**: `raid_firmware_ver` mira los discos de una conexión con `disco`, sin
  escribir ni tomarlos, y dice qué grupos y volúmenes hay, cómo están y por dónde van.
  `raid_firmware` arma el volumen nombrado, o todos. Un disco puede sostener varios;
  mientras alguno siga abierto, el disco está ocupado. `raid_agregar`, `raid_quitar`,
  `raid_marcar_fallido` y `raid_comprobar` valen igual que con los demás RAID. Un miembro que
  falla pone a trabajar a los repuestos sin que nadie lo pida (2026-12-27, escrito, sin
  compilar ni probar).
- **Quién lo lanza**: [sistema](sistema.md), si hay servicio de discos, en un grupo propio,
  para cerrar los volúmenes al apagar después de desmontar. Lo maneja [ancla](ancla.md).
- **Clases de volumen**: lineal, franjas, espejo con y sin diario, depósito de
  reserva delgada y delgado (en el depósito que se nombre, o en el del grupo,
  que se crea si no hay).
- **Solo lectura**: una conexión así no escribe, no vacía ni cambia nada, y
  solo abre conexiones de solo lectura.
- **Trabajo a ratos**: reconstrucciones, comprobaciones y mudanzas avanzan por
  pasos cuando no hay pedidos, y al menos uno cada 50 ms si los hay.
- **Claves**: la petición que las trae se borra en el servicio y en el cliente
  al usarlas; no salen en errores ni en el árbol.
- **Apagado y energía**: `APAGAR` (o cerrarse todas las conexiones) vacía y
  cierra de arriba abajo; antes de dormir vacía en el mismo orden.
- Los fallos se muestran completos en la consola, en la respuesta de las
  operaciones propias y en `ERRORES` del nodo (D-035).

## Lo que falta
- Consola y escritorio para el cifrado, los RAID propios y los volúmenes lógicos: solo los
  llaman las pruebas.
- Los volúmenes del firmware no se arman solos, y Nuvarok no puede estar instalado en uno:
  su partición se monta antes de lanzar este servicio.
- Si este servicio cae, `sistema` lanza otro sin tocar los demás (2026-12-27), pero lo que
  tenía armado queda suelto y sus montajes se quitan: hay que volver a armarlo.

## Se toca libremente
El cliente, los textos del árbol y el ritmo del trabajo a ratos.

## No tocar sin revisar
- `libres`: es lo único que impide dos capas sobre el mismo nodo.
- `agregar_base`: admisión de bases (solo lectura y solapamiento).
- `cerrar_nodo`: vaciar antes de cerrar y nunca con algo encima.

## Dónde tener más cuidado
- Cada capa recibe un préstamo del aparato de abajo (`nodos::Prestado`), no el
  aparato: cerrar una capa es soltarla. La identidad del préstamo es el número
  de nodo, y con ella se sabe qué nodo devolvió un conjunto.
- Todo lo que se pide a `cifrado`, `raid` y `volumenes` pasa por
  `adaptadores.rs`.
- Un solo hilo: una derivación de clave o un formateo detienen a los demás
  pedidos mientras duran.

## Pruebas
Sección de `inicio` (`pruebas/capas.rs`), en la zona `Capas` de la USB: bases
(pisadas y solo lectura), RAID1 y su sincronización atendiendo consultas, grupo,
volumen y cifrado encima, FAT por `disco::Cliente`, negativas de uso, depósito
con un volumen delgado, orden de
cierre y solo lectura, cerrar todo y volver a armar releyendo, clave incorrecta
y apagado.
