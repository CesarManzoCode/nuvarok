---
id: ctl-plataforma-huella-validity
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-validity
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-validity

Los lectores de Validity que dan la imagen. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `138a:0001` (VFS101), `0005` y `0008` (VFS301), `0050` (VFS0050), `0010`, `0011`, `0015`, `0017`, `0018` (VFS5011), `0091` (VFS7552). El controlador entrega imágenes; [lector-huella](lector-huella.md) registra, verifica e identifica con [huella](huella.md). La huella es la plantilla: se guarda fuera (Exportar e Importar).

- Sigue los guiones de órdenes de cada modelo (`datos/*.bin`, sacados de las fuentes).

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).
- Los guiones son bytes opacos del fabricante: no se editan a mano.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Los de sesión cifrada (`138a:0090`, `0097`) no tienen protocolo público en la fuente: no los toma ningún módulo.
- Probarlo con el aparato.
