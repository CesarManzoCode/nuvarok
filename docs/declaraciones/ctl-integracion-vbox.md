---
id: ctl-integracion-vbox
tipo: declaracion
capa: pieza
codigo: usuario/controladores/integracion/vbox
depende_de: [biblioteca, controlador, comun, comun-rutas]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-integracion-vbox

La integración con VirtualBox sobre HGCM, por el canal `vbox-hgcm` de
[ctl-buses-vbox](ctl-buses-vbox.md). [integracion](integracion.md); datos en
[I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Portapapeles de texto compartido, en las dos direcciones.
- Carpetas compartidas, como sistemas de archivos; avisa cuando cambia la lista.
- Arrastrar del anfitrión al huésped: recibe los archivos; una carpeta arrastrada queda
  aplanada (`carpeta - archivo`).
- Portapapeles y arrastrar solo mientras hay alguien en el escritorio.

## Dónde tener más cuidado
- Los servicios se conectan de nuevo tras dormir (ficha 0 del canal).
- Los parámetros vacíos de HGCM van como direcciones lineales: el anfitrión rechaza listas de
  páginas de largo 0.

### Lo que falta
- Arrastrar hacia el anfitrión.
- Portapapeles de HTML e imágenes, y el protocolo nuevo por trozos.
- El tamaño de la ventana lo atiende [ctl-video-vbox](ctl-video-vbox.md), no este módulo.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
