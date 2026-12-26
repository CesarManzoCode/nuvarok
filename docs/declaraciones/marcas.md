---
id: marcas
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/marcas
depende_de: [controlador, plataforma]
decisiones: [D-021, D-029, D-035]
errores: []
zonas_protegidas: []
---

# marcas

## Qué hace y qué promete
Lo que comparten los módulos de las marcas de portátiles. Un módulo da un `Equipo`
(sus partes, leer, ordenar, atender) y `controlador` arma el de la familia:
repone tras dormir lo último fijado (brillo, luces, perfil, límite de carga),
olvida lo fijado cuando una tecla lo cambia y no arranca sin ninguna parte,
diciendo por qué. Trae además las lecturas de búferes y las conversiones comunes.

## Se toca libremente
Textos.

## No tocar sin revisar
El ventilador no se repone aquí: el servicio lo devuelve al firmware y lo vuelve a pedir.

## Dónde tener más cuidado
La clave de una parte es su posición: las partes solo se agregan al arrancar.

## Pruebas
Ninguna.

## Lo que falta
- Interruptores (cámara, sobremarcha del panel, conmutador de gráfica, radios, bloqueo de Fn): la familia no tiene clase para ellos.
- Reconocer el modelo por DMI: un módulo no lo alcanza, así que no se escribe en ningún controlador embebido por modelo.
