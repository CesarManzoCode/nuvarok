---
id: ctl-red-virtio-net
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/virtio-net/
depende_de: [biblioteca, controlador, comun-virtio]
decisiones: [D-011, D-021, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-virtio-net

## Qué hace y qué promete
La red virtio (virtio 1.3, 5.1) sobre cualquier transporte. Fuentes: [I-084](../investigacion/externa/I-084.md).

- Hasta 4 pares de colas (`MQ`), cabecera de 10 o 12 bytes y búferes de recepción combinados (`MRG_RXBUF`).
- Suma al enviar (`CSUM`), comprobada al recibir (`GUEST_CSUM`; una suma a medias se completa), partición TCP de IPv4 e IPv6 (`HOST_TSO4/6`, con `ECN`).
- Cola de órdenes: varias colas, promiscuo, todos los grupos y tabla de direcciones.
- Anuncio tras migrar (`GUEST_ANNOUNCE`): una trama RARP (RFC 903) y la confirmación.
- Enlace, velocidad y dúplex del aparato.
- Al suspender se reinicia el aparato; al despertar, ante `DEVICE_NEEDS_RESET` o una cola rota, se arma entero otra vez con la MAC y el filtro puestos.

## Se toca libremente
La cantidad de búferes, ranuras y pares.

## No tocar sin revisar
- Al soltar o suspender, primero se reinicia el aparato y después se suelta la memoria de las colas.
- El envío va siempre en dos descriptores (cabecera y trama): lo exigen los aparatos antiguos sin `ANY_LAYOUT`.

## Dónde tener más cuidado
- La cola de órdenes es la `2 × max_virtqueue_pairs`, aunque se usen menos pares.
- El dúplex: la especificación se contradice entre la descripción del campo (1 completo) y la sección normativa; se usa 1 completo, 0 medio.
- Si el transporte comparte interrupciones, ante cualquier aviso se revisan todas las colas.

## Lo que falta
- Recibir segmentos grandes (`GUEST_TSO`, `GUEST_USO`, `RSC`): la pila no junta tramas mayores que el MTU.
- `CTRL_VLAN` no se acepta: con él el aparato tira lo que no esté en su tabla y no quita etiquetas.
- `USO`, `UFO`, `HASH_REPORT`, `RSS`, `NOTF_COAL`, `GUEST_HDRLEN` y las estadísticas del aparato.
- Del anuncio tras migrar, el ARP y el anuncio de vecino de IPv6 son de la pila, que no se entera.

## Pruebas
Ninguna: hace falta un anfitrión virtio.
