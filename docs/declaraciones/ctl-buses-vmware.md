---
id: ctl-buses-vmware
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/vmware
depende_de: [biblioteca, controlador, comun-globo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-vmware

Los servicios de VMware, como módulo de la familia `buses` para el aparato VMCI (15ad:0740).
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Pone la hora de pared con la del anfitrión al empezar, al despertar y cada minuto.
- Memoria prestada: cada segundo lee la meta y presta o recupera hasta 16 MiB.
- Atiende los pedidos del anfitrión: apagar y reiniciar (los pide a quien decide la energía),
  y le dice que puede hacerlo.
- Ofrece dos canales del anfitrión ([buses](buses.md)):
  - `raton-vmware`: operación 1 activa el puntero absoluto (vmmouse) y 2 lo apaga. Suceso: `x`
    y `y` (u16, 0 a 65535), botones, rueda, rueda horizontal y «los botones valen».
  - `vmware`: operación 1 manda un pedido al anfitrión y devuelve su respuesta entera; 2 lee
    el portapapeles por la puerta trasera (`[1, texto…]` si hay algo nuevo), 3 lo escribe y 4
    contesta el pedido `f` en espera. Sucesos:
    los pedidos del anfitrión que no atiende este controlador (`Resolution_Set`,
    `DisplayTopology_Set`, `dnd.transport`, `copypaste.transport`, `Set_Option`, `f` y el aviso
    `Capabilities_Register`), a los que ya se contestó que sí salvo `f` (copia de archivos):
    ese espera la operación 4 hasta 3 s, y mientras hay copia se mira cada 10 ms.
- Los usa [ctl-integracion-vmware](ctl-integracion-vmware.md).
- Socket de VMware (vSockets sobre VMCI): datagramas, el protocolo de flujo como servidor en el
  puerto 1024 y los datos por un par de colas de hasta 64 KiB. La conexión del anfitrión (CID 2)
  se ofrece como puerto serie `vsock1024`, como la de virtio; poner DTR en falso la cierra.

## Dónde tener más cuidado
- Una página que VMware no devuelve sigue prestada: no se usa.
- Las órdenes de la puerta trasera las filtra el núcleo.
- El anfitrión escribe las cabeceras de las colas: sus índices se comprueban antes de usarlos.
  Si no suelta las colas, esa memoria no se vuelve a usar.

### Lo que falta
- Sin el aparato VMCI no se carga.
- Sockets de máquina virtual para los programas: no hay familia ni llamada; por eso no hay
  conexiones salientes, más puertos, datagramas de usuario ni más de una conexión a la vez.
- VMCI por registros en memoria y datagramas por DMA (aparatos nuevos), y los timbres.
- Sin las órdenes del globo por lotes ni páginas de 2 MiB, ni metas de más de 32 bits.
- Sin suspender a pedido del anfitrión, sin informar direcciones IP ni nombre del equipo.
- El puntero se pregunta cada 10 ms mientras se mueve y cada 50 quieto: su interrupción es la
  del ratón PS/2, que tiene otro controlador.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
