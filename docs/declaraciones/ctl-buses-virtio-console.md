---
id: ctl-buses-virtio-console
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/virtio-console/
depende_de: [biblioteca, controlador, comun-virtio]
decisiones: [D-011, D-021, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-virtio-console

## Qué hace y qué promete
La consola virtio (virtio 1.3, 5.3). Cada puerto se ofrece como puerto serie (`puertoN`): el 0 siempre y, con `MULTIPORT`, hasta 16 que el anfitrión anuncia, pone y quita en caliente. El puerto `com.redhat.spice.0` no es un puerto serie: se ofrece como servicio del anfitrión (`spice`) y lo usa [ctl-integracion-spice](ctl-integracion-spice.md). Fuentes: [I-084](../investigacion/externa/I-084.md).

## Se toca libremente
Los búferes y lo que se guarda sin leer (64 KiB por puerto).

## No tocar sin revisar
- Las colas de todos los puertos se arman antes de `DRIVER_OK`; la numeración salta las dos de control.
- El nombre de un puerto llega después de anunciarlo: al saberse que es el de SPICE se retira y se ofrece de nuevo.

## Dónde tener más cuidado
- Lo ofrecido sobrevive al módulo en manos de otro: al soltarlo se reinicia el aparato ya.
- El envío espera a que el anfitrión tome los datos, con el plazo del que escribe.

## Lo que falta
- El tamaño de la consola (`F_SIZE`) y el mensaje de cambio de tamaño: un puerto serie no tiene tamaño.
- La escritura de emergencia (`F_EMERG_WRITE`): es para el núcleo antes de los controladores.
- Que alguien muestre una consola del sistema en un puerto marcado como de consola.

## Pruebas
Ninguna: hace falta un anfitrión virtio.
