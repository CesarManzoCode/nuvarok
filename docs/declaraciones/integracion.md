---
id: integracion
tipo: declaracion
capa: pieza
codigo: usuario/integracion
depende_de: [comun, biblioteca, administrador, controlador, catalogo, archivos, archivos-remotos, entorno]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: [E-432]
zonas_protegidas: []
---

# integracion

La integración con la máquina anfitriona: el servicio `integracion` y la familia
`Integracion` (`controlador/src/familias/integracion.rs`) de sus módulos. Solo existe dentro
de una máquina virtual. Datos de cada anfitrión: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Carga los módulos: [ctl-integracion-virtio-fs](ctl-integracion-virtio-fs.md),
  [ctl-integracion-vbox](ctl-integracion-vbox.md),
  [ctl-integracion-vmware](ctl-integracion-vmware.md),
  [ctl-integracion-spice](ctl-integracion-spice.md) y
  [ctl-integracion-hyperv](ctl-integracion-hyperv.md).
- Cada módulo da portapapeles de texto, carpetas compartidas, tamaño de la ventana y
  archivos que llegan, según lo que su anfitrión tenga; lo demás queda en lo que la familia
  trae por omisión (no soportado).
- Monta cada carpeta compartida en `/compartidas/<nombre>` por
  [archivos-remotos](archivos-remotos.md), con un hilo por carpeta.
- Lo arrastrado se guarda en `Recibidos` de quien está en el escritorio, con su credencial,
  sin pisar nada (se agrega un número al nombre). Algunos anfitriones no dicen antes el
  tamaño (`TAMANO_DESCONOCIDO`).
- Portapapeles y tamaño van y vienen con el escritorio (`entorno::integracion::Mensaje`);
  `sistema` le dice quién entra y le da sus conexiones con `archivos`.

## Dónde tener más cuidado
- Todo nombre del anfitrión pasa por `nombre_valido`; los textos tienen tope.
- Sin nadie en el escritorio no se recibe ni portapapeles ni archivos.

### Lo que falta
- Solo texto en el portapapeles: ni imágenes ni archivos copiados.
- Nada se arrastra de Nuvarok al anfitrión: el escritorio no arrastra archivos.
- Solo la primera pantalla sigue el tamaño de la ventana.
- En la carpeta compartida el dueño y los permisos son los que diga cada anfitrión; no hay
  atributos extendidos ni aviso de cambios hechos del otro lado.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
