---
id: ctl-integracion-hyperv
tipo: declaracion
capa: pieza
codigo: usuario/controladores/integracion/hyperv
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-integracion-hyperv

La copia de archivos de Hyper-V hacia el huésped (`Copy-VMFile`, con «Servicios de invitado»
activados), sobre su canal de VMBus. [integracion](integracion.md); datos en
[I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Negocia como servicio de integración (marco hasta 3, mensajes 1.1) y recibe cada archivo en
  `Recibidos` de quien está en el escritorio; sin nadie, contesta que falló.

## Dónde tener más cuidado
- Los trozos solo se aceptan de corrido y sin pasar el tamaño anunciado.

### Lo que falta
- La ruta de destino que pide el anfitrión no se usa, ni «sobrescribir»: todo va a
  `Recibidos` sin pisar nada.
- El anfitrión no se entera si el disco falla después de recibido el trozo.
- Hyper-V solo comparte portapapeles y carpetas en la sesión mejorada (RDP), que no hay; y no
  avisa el tamaño de su ventana fuera de ella.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
