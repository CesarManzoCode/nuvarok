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

## Dónde tener más cuidado
- Una página que VMware no devuelve sigue prestada: no se usa.
- Las órdenes de la puerta trasera las filtra el núcleo.

### Lo que falta
- Sin el aparato VMCI no se carga, y no se usa para hablar (datagramas, vSockets).
- Sin las órdenes del globo por lotes ni páginas de 2 MiB, ni metas de más de 32 bits.
- Sin suspender a pedido del anfitrión, sin informar direcciones IP ni nombre del equipo, sin
  copiar y pegar ni carpetas compartidas.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
